//! `JSON.parse`/`JSON.stringify`/`.field`/`[i]`/`Number`/`String`/`Boolean`
//! on the `HirType::Json` dynamic value (see `thaw_hir::HirExpr::JsonGet`
//! et al. and `thaw-llvm::hir_codegen`).
//!
//! A `Json` value at the LLVM level is an opaque pointer to a
//! `Box<Value>` -- this file's own shared representation (see `Value`'s
//! doc comment), not `serde_json::Value`. Values that cross the dynamic
//! runtime bridge are explicitly destroyed once their ownership ends;
//! longer-lived user values remain live for the process lifetime like
//! other Thaw heap values.
//!
//! The compiled user-facing calls check runtime status after operations
//! that can fail, then raise through the existing HIR exception channel.
//! Internal marshaling callers retain the pointer/scalar FFI ABI.
//!
//! A genuinely *missing* key/index (`thaw_json_get`/`thaw_json_index`)
//! degrades to a distinct `$__thaw_napi_undefined$`-tagged sentinel
//! object (`napi_undefined_value`/`is_napi_undefined`), not plain JSON
//! `null` -- keeping "the key is absent" and "the key is present with
//! an explicit `null`" distinguishable the way real JS's `undefined`
//! and `null` are, through `typeof`/truthiness/`String()`/`===`/`==`.
//! `Number()`/`thaw_json_as_number` maps that sentinel to `NaN`, matching
//! real `Number(undefined)`, so a missing key is neither `== 0` nor usable
//! in arithmetic (real JS behavior).
//!
//! User-facing `JSON.stringify(...)` *does* omit/null a nested sentinel
//! value the way real `JSON.stringify` treats a real `undefined`
//! (`ordered_json_omitting_undefined`/`filtered_json_omitting_undefined`,
//! reached via `thaw_json_stringify_public` and its `_number_space`/
//! `_string_space`/`_keys*` siblings) -- but the *plain* `thaw_json_
//! stringify` (no `_public` suffix) deliberately stays unaware: it's also
//! load-bearing for unrelated internal argument/result marshaling that
//! needs the sentinel's exact shape preserved verbatim, so giving it the
//! same omitting behavior would silently corrupt that mechanism instead
//! (see `ordered_json`'s own doc comment for the full story, including
//! the earlier attempt and regression that led to this split). The
//! *top-level* sentinel case (`JSON.stringify(x)` where `x` itself, not
//! a nested field/element, is `undefined`) is handled too, in the three
//! public entry points themselves rather than the nested-value helpers
//! above -- see `top_level_undefined_string`'s own doc comment for why
//! that's a string approximation rather than a real `undefined` return.

use std::cell::{Cell, RefCell, UnsafeCell};
use std::collections::{HashMap, HashSet};
use std::ffi::{c_void, CString};
use std::os::raw::c_char;
use std::rc::Rc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Mutex;
use thaw_arena::NativeStr as CStr;

mod text;
use text::Text;
mod fields;
pub(crate) mod http_glue;
mod native_links;
use fields::Fields;
mod structured_clone;

/// A live-shared native array -- `Rc` gives every read of the same
/// logical array (via `Value::clone`) a handle to the *same* underlying
/// `Vec`, so a mutation through one alias (`thaw_json_index_set`, or a
/// `Vec::push` from the Map/Set helpers below) is observable through
/// every other alias, matching real JS's own array/object reference
/// semantics. `UnsafeCell` (not `RefCell`) because `thaw_json_index_get_
/// mut`'s own contract -- a raw pointer to a slot *inside* the
/// container, valid only for the caller's own short, single-expression
/// use (see that function's doc comment) -- needs a plain `*mut` it can
/// return across the FFI boundary; a `RefCell` guard's lifetime can't
/// cross that boundary at all.
type SharedArray = Rc<SharedValue<Vec<Slot>>>;
/// See `SharedArray`'s own doc comment -- identical reasoning, for
/// objects. `IndexMap` preserves insertion order for the consumers of
/// `ordered_object_fields`; WTF-8 keys retain UTF-16 property identity.
type SharedObject = Rc<SharedValue<Fields>>;

/// A native lease on one JS value. The bridge installs the release
/// operation before decoding a callback graph; cloning a Json value shares
/// this lease, so only its final owner releases the handle. The handle ID is
/// canonical in the JS engine's registry (Object.is) and is stable for aliases.
pub(crate) struct HostLease {
    handle: u64,
    release: extern "C" fn(u64) -> u8,
    /// Framed text of the native Error this lease projects: a caught class instance held in `any`.
    error_frame: std::cell::OnceCell<CString>,
}

// A decoded N-API instance graph node owns one positive native reference.
// The object Rc shares it across native Json aliases; the last owner releases
// only after graph edges have been detached (see release_isolated_json_cycles).
struct NapiLease {
    handle: u64,
    reference: u64,
    release: extern "C" fn(u64) -> u8,
}

impl Drop for NapiLease {
    fn drop(&mut self) {
        without_typed_decode_scope(|| (self.release)(self.reference));
    }
}

#[derive(Clone, Copy)]
struct NapiHandleOperations {
    retain: extern "C" fn(u64) -> u64,
    release: extern "C" fn(u64) -> u8,
}

thread_local! {
    static NAPI_HANDLE_OPERATIONS: Cell<Option<NapiHandleOperations>> = const { Cell::new(None) };
}

#[no_mangle]
pub extern "C" fn thaw_json_register_napi_handle_operations(
    retain: extern "C" fn(u64) -> u64,
    release: extern "C" fn(u64) -> u8,
) {
    NAPI_HANDLE_OPERATIONS.with(|slot| slot.set(Some(NapiHandleOperations { retain, release })));
}

#[repr(C)]
pub(crate) struct HostHandleResult {
    value: u64,
    error: *const c_char,
}

#[repr(C)]
pub(crate) struct HostTextResult {
    value: *const c_char,
    error: *const c_char,
}

/// `tag`: 0 an owned `handle` (or `error`), 1 number, 2 boolean (`number` is 0 or 1), 3 null, 4 undefined.
#[repr(C)]
pub(crate) struct HostPrimitiveResult {
    tag: u8,
    handle: u64,
    number: f64,
    error: *const c_char,
}

type HostPrimitiveGet = extern "C" fn(u64, *const c_char) -> HostPrimitiveResult;

#[derive(Clone, Copy)]
struct HostOperations {
    retain: extern "C" fn(u64) -> u8,
    release: extern "C" fn(u64) -> u8,
    get: extern "C" fn(u64, *const c_char) -> HostHandleResult,
    query: extern "C" fn(u64, u8) -> HostTextResult,
    date_set: extern "C" fn(u64, f64) -> HostTextResult,
    set: extern "C" fn(u64, *const c_char, *const c_char) -> HostHandleResult,
    predicate: extern "C" fn(u64, *const c_char, u8) -> HostHandleResult,
    enumerate: extern "C" fn(u64, u8) -> HostTextResult,
}

#[derive(Clone, Copy)]
struct ErrorFactoryOperations {
    create: extern "C" fn(*const c_char) -> HostHandleResult,
    lookup: extern "C" fn(*const c_void, *const c_char) -> HostHandleResult,
    intern: extern "C" fn(*const c_void, *const c_char, u64) -> HostHandleResult,
}

impl Drop for HostLease {
    fn drop(&mut self) {
        forget_native_identity(self.handle);
        without_typed_decode_scope(|| (self.release)(self.handle));
    }
}

type GraphOriginSerials = (u64, HashMap<usize, (u64, GraphOriginRef)>);

thread_local! {
    static HOST_OPERATIONS: Cell<Option<HostOperations>> = const { Cell::new(None) };
    static HOST_PRIMITIVE_GET: Cell<Option<HostPrimitiveGet>> = const { Cell::new(None) };
    static ERROR_FACTORY_OPERATIONS: Cell<Option<ErrorFactoryOperations>> = const { Cell::new(None) };
    // Which JS engine backs this program's JS handles: 0 = no JS engine (default), 1 = thaw-js.
    static JS_ENGINE: Cell<u8> = const { Cell::new(0) };
    static HOST_ERROR: RefCell<Option<String>> = const { RefCell::new(None) };
    // `None` is a boundary while a trusted Host/NAPI callback executes.
    // User reentry without its own decode scope must not join the caller's ledger.
    static TYPED_DECODE_SCOPES: RefCell<Vec<Option<TypedDecodeScope>>> = const { RefCell::new(Vec::new()) };
    // Identity serials handed to the JS realm with each graph-encoded container, so a JS shadow
    // of a native object still compares `===` to the native original it came from.
    static GRAPH_ORIGIN_SERIALS: RefCell<GraphOriginSerials> =
        RefCell::new((0, HashMap::new()));
}

enum GraphOriginRef {
    Array(std::rc::Weak<SharedValue<Vec<Slot>>>),
    Object(std::rc::Weak<SharedValue<Fields>>),
}

impl GraphOriginRef {
    fn is_alive_for(&self, value: &Value) -> bool {
        match (self, value) {
            (GraphOriginRef::Array(weak), Value::Array(rc)) => {
                std::ptr::eq(weak.as_ptr(), Rc::as_ptr(rc)) && weak.strong_count() > 0
            }
            (GraphOriginRef::Object(weak), Value::Object(rc)) => {
                std::ptr::eq(weak.as_ptr(), Rc::as_ptr(rc)) && weak.strong_count() > 0
            }
            _ => false,
        }
    }
}

/// A never-reused serial for a plain native container, or 0 for anything else (hosts, branded
/// wrappers, leased N-API objects). The weak reference pins the allocation, so its address
/// cannot be recycled while the entry exists.
fn graph_origin_serial(value: &Value) -> u64 {
    if is_branded_wrapper(value) {
        return 0;
    }
    let (address, weak) = match value {
        Value::Array(rc) => (
            Rc::as_ptr(rc) as usize,
            GraphOriginRef::Array(Rc::downgrade(rc)),
        ),
        Value::Object(rc) if rc.napi_lease.borrow().is_none() => (
            Rc::as_ptr(rc) as usize,
            GraphOriginRef::Object(Rc::downgrade(rc)),
        ),
        _ => return 0,
    };
    GRAPH_ORIGIN_SERIALS.with(|table| {
        let (next, entries) = &mut *table.borrow_mut();
        if let Some((serial, existing)) = entries.get(&address) {
            if existing.is_alive_for(value) {
                return *serial;
            }
        }
        // ponytail: sweeps dead entries only when the table doubles; fine until profiling says otherwise
        if entries.len() >= 4096 && entries.len().is_power_of_two() {
            entries.retain(|_, (_, entry)| match entry {
                GraphOriginRef::Array(weak) => weak.strong_count() > 0,
                GraphOriginRef::Object(weak) => weak.strong_count() > 0,
            });
        }
        *next += 1;
        entries.insert(address, (*next, weak));
        *next
    })
}

#[derive(Default)]
struct TypedDecodeScope {
    // a set: decoding a big array tracks every element, and each is looked up first
    children: indexmap::IndexSet<usize>,
    handles: Vec<u64>,
    origins: Vec<(usize, u64, u64)>,
}

fn track_typed_decode_child(value: *mut Value) -> *mut Value {
    TYPED_DECODE_SCOPES.with(|scopes| {
        let mut scopes = scopes.borrow_mut();
        if scopes.is_empty() {
            return;
        }
        if scopes.iter().any(|scope| {
            scope
                .as_ref()
                .is_some_and(|scope| scope.children.contains(&(value as usize)))
        }) {
            return;
        }
        if let Some(scope) = scopes.last_mut().and_then(Option::as_mut) {
            scope.children.insert(value as usize);
        }
    });
    value
}

#[no_mangle]
pub extern "C" fn thaw_json_typed_decode_scope_own(value: *mut Value) {
    if !value.is_null() {
        track_typed_decode_child(value);
    }
}

fn untrack_typed_decode_child(value: *mut Value) {
    TYPED_DECODE_SCOPES.with(|scopes| {
        for scope in scopes
            .borrow_mut()
            .iter_mut()
            .rev()
            .filter_map(Option::as_mut)
        {
            if scope.children.swap_remove(&(value as usize)) {
                break;
            }
        }
    });
}

#[no_mangle]
pub extern "C" fn thaw_json_typed_decode_scope_begin() {
    TYPED_DECODE_SCOPES.with(|scopes| scopes.borrow_mut().push(Some(TypedDecodeScope::default())));
}

struct SuspendedTypedDecodeScope;

impl Drop for SuspendedTypedDecodeScope {
    fn drop(&mut self) {
        let _ = TYPED_DECODE_SCOPES.try_with(|scopes| {
            let boundary = scopes.borrow_mut().pop();
            debug_assert!(matches!(boundary, Some(None)));
        });
    }
}

fn without_typed_decode_scope<T>(callback: impl FnOnce() -> T) -> T {
    if TYPED_DECODE_SCOPES
        .try_with(|scopes| scopes.borrow_mut().push(None))
        .is_err()
    {
        return callback();
    }
    let _boundary = SuspendedTypedDecodeScope;
    callback()
}

/// Mode 0 disarms a completed top-level conversion, 1 rolls it back, and 2
/// merges a completed nested conversion into its parent's failure ownership.
#[no_mangle]
pub extern "C" fn thaw_json_typed_decode_scope_end(mode: u8) {
    let Some(scope) = TYPED_DECODE_SCOPES
        .with(|scopes| scopes.borrow_mut().pop())
        .flatten()
    else {
        return;
    };
    if mode == 2 {
        TYPED_DECODE_SCOPES.with(|scopes| {
            if let Some(parent) = scopes.borrow_mut().last_mut().and_then(Option::as_mut) {
                parent.children.extend(scope.children);
                parent.handles.extend(scope.handles);
                parent.origins.extend(scope.origins);
            }
        });
        return;
    }
    if mode == 0 {
        return;
    }
    // Cleanup callbacks may report their own Host error. Keep the conversion's
    // original state and do not let a cleanup-only error poison the next call.
    let original_host_error = HOST_ERROR.with(|slot| slot.borrow_mut().take());
    // Remove sidecar entries before any release callback can re-enter and
    // observe or reuse the arena closure address. A successful conversion
    // disarms this list; a later sibling failure rolls it back.
    for (closure, handle, serial) in scope.origins.into_iter().rev() {
        let removed = CALLBACK_ORIGINS.with(|origins| {
            let mut origins = origins.borrow_mut();
            if origins.get(&closure) == Some(&(handle, serial)) {
                origins.remove(&closure)
            } else {
                None
            }
        });
        if removed.is_some() {
            if let Some(ops) = HOST_OPERATIONS.with(|slot| slot.get()) {
                without_typed_decode_scope(|| (ops.release)(handle));
            }
        }
    }
    // Remove the scope before dropping any child or handle: release callbacks
    // can re-enter a separate typed decoder on this thread.
    for child in scope.children.into_iter().rev() {
        unsafe { thaw_json_destroy(child as *mut Value) };
    }
    for handle in scope.handles.into_iter().rev() {
        if let Some(ops) = HOST_OPERATIONS.with(|slot| slot.get()) {
            without_typed_decode_scope(|| (ops.release)(handle));
        }
    }
    HOST_ERROR.with(|slot| *slot.borrow_mut() = original_host_error);
}

// A decoded JS Function closure owns exactly one independently retained
// original handle. Its arena reachability controls that handle's lifetime.
thread_local! {
    static CALLBACK_ORIGINS: RefCell<HashMap<usize, (u64, u64)>> = RefCell::new(HashMap::new());
    static NEXT_CALLBACK_ORIGIN: Cell<u64> = const { Cell::new(0) };
}

fn reset_callback_origins(tracing: bool) {
    let dead = CALLBACK_ORIGINS.with(|origins| {
        origins
            .borrow()
            .iter()
            .filter_map(|(&closure, &(handle, serial))| {
                (!tracing || thaw_arena::was_reclaimed(closure))
                    .then_some((closure, handle, serial))
            })
            .collect::<Vec<_>>()
    });
    for (closure, handle, serial) in dead {
        let removed = CALLBACK_ORIGINS.with(|origins| {
            let mut origins = origins.borrow_mut();
            if origins.get(&closure) == Some(&(handle, serial)) {
                origins.remove(&closure)
            } else {
                None
            }
        });
        if removed.is_some() {
            // Release callbacks may report a cleanup-only Host error; keep
            // the error that preceded arena reset authoritative.
            let prior = HOST_ERROR.with(|slot| slot.borrow_mut().take());
            if let Some(ops) = HOST_OPERATIONS.with(|slot| slot.get()) {
                without_typed_decode_scope(|| (ops.release)(handle));
            }
            HOST_ERROR.with(|slot| *slot.borrow_mut() = prior);
        }
    }
}

/// Acquires one callback-origin reference for either a live Host value or a
/// branded handle placeholder. The active typed scope keeps failure ownership
/// through registration and transfers lifetime to the sidecar only on success.
#[no_mangle]
pub unsafe extern "C" fn thaw_json_callback_origin_acquire(value: *const Value) -> u64 {
    let Some(value) = (unsafe { value.as_ref() }) else {
        return 0;
    };
    let handle = unsafe { thaw_json_borrowed_handle_id(value as *const Value) };
    if handle == 0 {
        return 0;
    }
    // A branded marker is only a handle carrier. The typed Function lane
    // must verify the live value, including for an already-decoded Host.
    if host_query_handle(handle, 14).as_deref() != Some("1") {
        set_host_error("Callback origin is not a function".into());
        return 0;
    }
    let retained = HOST_OPERATIONS
        .with(|slot| slot.get())
        .is_some_and(|ops| without_typed_decode_scope(|| (ops.retain)(handle)) != 0);
    if !retained {
        return 0;
    }
    TYPED_DECODE_SCOPES.with(|scopes| {
        if let Some(scope) = scopes.borrow_mut().last_mut().and_then(Option::as_mut) {
            scope.handles.push(handle);
        }
    });
    handle
}

/// Associates the acquired reference with its initialized arena closure.
/// The active conversion scope still owns rollback until all sibling fields
/// complete; on success the sidecar owns the reference until arena reset.
#[no_mangle]
pub extern "C" fn thaw_json_register_callback_origin(closure: *const u8, handle: u64) -> u8 {
    if closure.is_null() || handle == 0 {
        set_host_error("Invalid callback origin".into());
        return 0;
    }
    let Some(serial) = NEXT_CALLBACK_ORIGIN.with(|next| {
        next.get()
            .checked_add(1)
            .inspect(|serial| next.set(*serial))
    }) else {
        set_host_error("Callback origin serial exhausted".into());
        return 0;
    };
    let inserted = CALLBACK_ORIGINS.with(|origins| {
        let mut origins = origins.borrow_mut();
        if let std::collections::hash_map::Entry::Vacant(e) = origins.entry(closure as usize) {
            e.insert((handle, serial));
            true
        } else {
            false
        }
    });
    if !inserted {
        set_host_error("Callback origin already registered".into());
        return 0;
    }
    thaw_arena::register_reset_hook(reset_callback_origins);
    TYPED_DECODE_SCOPES.with(|scopes| {
        // A reentrant callback may sit behind a None boundary; never steal
        // an identically numbered retain from its suspended parent scope.
        if let Some(scope) = scopes.borrow_mut().last_mut().and_then(Option::as_mut) {
            if let Some(index) = scope.handles.iter().rposition(|id| *id == handle) {
                scope.handles.swap_remove(index);
                scope.origins.push((closure as usize, handle, serial));
            }
        }
    });
    1
}

thread_local! {
    // Adapter closure -> the callback it adapts, so a callback passed more than
    // once through a signature-adapting wrapper keeps one identity at the host
    // boundary (`emitter.on(e, f); emitter.off(e, f)`).
    static CLOSURE_ALIASES: RefCell<HashMap<usize, usize>> = RefCell::new(HashMap::new());
}

fn reset_closure_aliases(tracing: bool) {
    CLOSURE_ALIASES.with(|aliases| {
        aliases
            .borrow_mut()
            .retain(|&adapter, _| tracing && !thaw_arena::was_reclaimed(adapter))
    });
}

/// Records that `adapter` only forwards to `original`; returns `adapter`.
#[no_mangle]
pub extern "C" fn thaw_closure_alias_register(
    adapter: *const u8,
    original: *const u8,
) -> *const u8 {
    if !adapter.is_null() && !original.is_null() && adapter != original {
        thaw_arena::register_metadata_reset_hook(reset_closure_aliases);
        CLOSURE_ALIASES.with(|aliases| {
            aliases
                .borrow_mut()
                .insert(adapter as usize, original as usize)
        });
    }
    adapter
}

/// The closure an adapter chain ultimately forwards to (the closure itself if
/// it is not an adapter).
#[no_mangle]
pub extern "C" fn thaw_closure_alias_resolve(closure: *const u8) -> *const u8 {
    CLOSURE_ALIASES.with(|aliases| {
        let aliases = aliases.borrow();
        let mut current = closure as usize;
        for _ in 0..16 {
            match aliases.get(&current) {
                Some(&next) => current = next,
                None => break,
            }
        }
        current as *const u8
    })
}

/// Releases the origin lease of a decoded JS function closure now, instead of at the arena reset that reclaims the
/// closure. The caller proved nothing keeps the closure past this point. The sidecar entry is cleared exactly once
/// (before the release callback can re-enter), so a second call, or a call after the arena reset already released it,
/// is a no-op. Returns 1 when a lease was released.
#[no_mangle]
pub extern "C" fn thaw_json_release_callback_origin(closure: *const u8) -> u8 {
    if closure.is_null() {
        return 0;
    }
    let removed = CALLBACK_ORIGINS.with(|origins| origins.borrow_mut().remove(&(closure as usize)));
    let Some((handle, _serial)) = removed else {
        return 0;
    };
    let prior = HOST_ERROR.with(|slot| slot.borrow_mut().take());
    if let Some(ops) = HOST_OPERATIONS.with(|slot| slot.get()) {
        without_typed_decode_scope(|| (ops.release)(handle));
    }
    HOST_ERROR.with(|slot| *slot.borrow_mut() = prior);
    1
}

#[no_mangle]
pub extern "C" fn thaw_json_callback_origin_handle(closure: *const u8) -> u64 {
    CALLBACK_ORIGINS.with(|origins| {
        origins
            .borrow()
            .get(&(closure as usize))
            .map_or(0, |(handle, _)| *handle)
    })
}

fn set_host_error(message: String) {
    HOST_ERROR.with(|slot| {
        let mut pending = slot.borrow_mut();
        if pending.is_none() {
            *pending = Some(message);
        }
    });
}

/// Registration is scoped to the thread running the reentrant JS-engine
/// callback. `thaw-std` has no link dependency on the optional JS runtime.
#[no_mangle]
pub extern "C" fn thaw_json_register_host_operations(
    retain: extern "C" fn(u64) -> u8,
    release: extern "C" fn(u64) -> u8,
    get: extern "C" fn(u64, *const c_char) -> HostHandleResult,
    query: extern "C" fn(u64, u8) -> HostTextResult,
    date_set: extern "C" fn(u64, f64) -> HostTextResult,
    set: extern "C" fn(u64, *const c_char, *const c_char) -> HostHandleResult,
    predicate: extern "C" fn(u64, *const c_char, u8) -> HostHandleResult,
    enumerate: extern "C" fn(u64, u8) -> HostTextResult,
) {
    HOST_OPERATIONS.with(|slot| {
        slot.set(Some(HostOperations {
            retain,
            release,
            get,
            query,
            date_set,
            set,
            predicate,
            enumerate,
        }))
    });
}

/// Optional: a property read that answers primitives without allocating a handle; without it `get` is used.
#[no_mangle]
pub extern "C" fn thaw_json_register_host_primitive_get(get: HostPrimitiveGet) {
    HOST_PRIMITIVE_GET.with(|slot| slot.set(Some(get)));
}

/// Registers the optional JS Error factory and native-object identity bridge. The standard
/// library stays usable without a JS engine; when absent, framed errors keep the native JSON fallback.
#[no_mangle]
pub extern "C" fn thaw_json_register_error_factory(
    create: extern "C" fn(*const c_char) -> HostHandleResult,
    lookup: extern "C" fn(*const c_void, *const c_char) -> HostHandleResult,
    intern: extern "C" fn(*const c_void, *const c_char, u64) -> HostHandleResult,
) {
    ERROR_FACTORY_OPERATIONS.with(|slot| {
        slot.set(Some(ErrorFactoryOperations {
            create,
            lookup,
            intern,
        }))
    });
}

/// Records the engine id reported by the linked JS engine (`thaw_js_engine_id` / `thaw_tjs_engine_id`).
#[no_mangle]
pub extern "C" fn thaw_json_set_js_engine(id: u8) {
    JS_ENGINE.with(|engine| engine.set(id));
}

pub(crate) fn engine_is_thaw_js() -> bool {
    JS_ENGINE.with(|engine| engine.get()) == 1
}

#[no_mangle]
pub extern "C" fn thaw_json_take_host_error() -> *const c_char {
    HOST_ERROR
        .with(|error| error.borrow_mut().take())
        .map(|message| thaw_arena::owned_string(message).cast_const())
        .unwrap_or(std::ptr::null())
}

fn canonical_bigint_decimal(value: &str) -> bool {
    let digits = value.strip_prefix('-').unwrap_or(value);
    !digits.is_empty()
        && (digits == "0" || !digits.starts_with('0'))
        && (!value.starts_with('-') || digits != "0")
        && digits.bytes().all(|byte| byte.is_ascii_digit())
}

fn host_value_from_owned_handle(handle: u64) -> Option<Value> {
    // Handle 0 is `undefined` at every thaw-js boundary; it holds no reference to retain or release.
    if handle == 0 {
        return Some(napi_undefined_value());
    }
    let ops = HOST_OPERATIONS.with(|slot| slot.get())?;
    let lease = HostLease {
        handle,
        release: ops.release,
        error_frame: Default::default(),
    };
    // A property read may return a primitive. Materialize those as native
    // scalars so strict equality, Object.is and SameValueZero retain their
    // established number/string/undefined semantics (including -0/NaN).
    // Objects, functions and Symbols retain live JS identity; BigInt is a value.
    let kind = host_query(&lease, 0)?;
    let value = match kind.as_str() {
        "undefined" => napi_undefined_value(),
        "boolean" => Value::Bool(host_query(&lease, 1)?.as_str() == "1"),
        "number" => {
            let text = host_query(&lease, 10)?;
            let number = match text.as_str() {
                "NaN" => f64::NAN,
                "Infinity" => f64::INFINITY,
                "-Infinity" => f64::NEG_INFINITY,
                _ => match text.parse::<f64>() {
                    Ok(number) => number,
                    Err(_) => {
                        set_host_error("Invalid host number value".into());
                        return None;
                    }
                },
            };
            number_value(number)
        }
        "bigint" => {
            let text = host_query(&lease, 10)?;
            if !canonical_bigint_decimal(&text) {
                set_host_error("Invalid host BigInt value".into());
                return None;
            }
            Value::BigInt(text)
        }
        "string" => {
            let text = host_query(&lease, 3)?;
            let Some(parsed) = JsonParser::new(text.as_bytes()).parse() else {
                set_host_error("Invalid host string value".into());
                return None;
            };
            match parsed {
                value @ (Value::String(_) | Value::Wtf8(_)) => value,
                _ => {
                    set_host_error("Invalid host string value".into());
                    return None;
                }
            }
        }
        "object" if host_query(&lease, 7)?.as_str() == "1" => Value::Null,
        _ => return Some(Value::Host(Rc::new(lease))),
    };
    Some(value)
}

fn host_value_from_borrowed_handle(handle: u64) -> Option<Value> {
    host_value_from_borrowed_handle_kind(handle, false)
}

/// `known_object`: the wire says the handle holds an object or function, which is never a BigInt, so the `typeof`
/// round trip is skipped.
fn host_value_from_borrowed_handle_kind(handle: u64, known_object: bool) -> Option<Value> {
    if handle == 0 {
        return Some(napi_undefined_value());
    }
    let ops = HOST_OPERATIONS.with(|slot| slot.get())?;
    if without_typed_decode_scope(|| (ops.retain)(handle)) == 0 {
        return None;
    }
    let lease = HostLease {
        handle,
        release: ops.release,
        error_frame: Default::default(),
    };
    if known_object {
        return Some(Value::Host(Rc::new(lease)));
    }
    if host_query(&lease, 0)?.as_str() == "bigint" {
        let decimal = host_query(&lease, 10)?;
        if !canonical_bigint_decimal(&decimal) {
            set_host_error("Invalid host BigInt value".into());
            return None;
        }
        return Some(Value::BigInt(decimal));
    }
    Some(Value::Host(Rc::new(lease)))
}

/// Convert a retained JS object into the existing live Json Host lease.
/// The caller keeps ownership of `handle` and releases it after this call;
/// `host_value_from_borrowed_handle` retains an independent reference.
#[no_mangle]
pub extern "C" fn thaw_json_host_from_borrowed_handle(handle: u64) -> *mut Value {
    match host_value_from_borrowed_handle(handle) {
        Some(Value::Host(lease)) => {
            let kind = host_query(&lease, 0);
            let is_live_object = match kind.as_deref() {
                Some("function") => true,
                Some("object") => host_query(&lease, 7).as_deref() == Some("0"),
                _ => false,
            };
            if is_live_object {
                thaw_json_track_arena_owned_root(leak(Value::Host(lease)))
            } else {
                set_host_error("Live JSON object builder returned a nonobject".into());
                std::ptr::null_mut()
            }
        }
        Some(_) => {
            set_host_error("Live JSON object builder returned a nonobject".into());
            std::ptr::null_mut()
        }
        None => {
            set_host_error("Unable to retain live JSON object".into());
            std::ptr::null_mut()
        }
    }
}

/// A thaw-js call result that is the one-key handle marker `{"__thaw_tjs_handle__": id}` becomes the
/// live host lease for that handle (the marker's reference passes to the lease); any other value is
/// returned unchanged, except that framed Error strings inside it (at any depth) become Error values.
#[no_mangle]
pub extern "C" fn thaw_json_adopt_handle_marker(value: *mut Value) -> *mut Value {
    let handle = unsafe { value.as_ref() }
        .and_then(|v| v.as_object())
        .filter(|fields| fields.len() == 1)
        .and_then(|fields| fields.get(b"__thaw_tjs_handle__".as_slice()))
        .and_then(|v| v.as_f64())
        // Id 0 is `undefined` (see `host_value_from_owned_handle`), so it adopts too.
        .filter(|handle| handle.is_finite() && *handle >= 0.0 && handle.fract() == 0.0)
        .map(|handle| handle as u64);
    let Some(handle) = handle else {
        return revive_framed_errors_in_place(value);
    };
    if handle != 0 && HOST_OPERATIONS.with(|slot| slot.get()).is_none() {
        return revive_framed_errors_in_place(value);
    }
    match host_value_from_owned_handle(handle) {
        Some(adopted) => {
            unsafe { thaw_json_destroy(value) };
            thaw_json_track_arena_owned_root(leak(materialize_native_wrapper(adopted)))
        }
        None => revive_framed_errors_in_place(value),
    }
}

/// Convert a borrowed retained JS value of any kind into a Json value: primitives
/// materialize as native scalars, objects/functions as a live Host lease. The
/// lease retains its own reference; the caller keeps its handle.
#[no_mangle]
pub extern "C" fn thaw_json_from_borrowed_handle(handle: u64) -> *mut Value {
    // Handle 0 is `undefined`: nothing to retain, so no host operations are needed.
    if handle == 0 {
        return match host_value_from_owned_handle(0) {
            Some(value) => {
                thaw_json_track_arena_owned_root(leak(materialize_native_wrapper(value)))
            }
            None => std::ptr::null_mut(),
        };
    }
    let Some(ops) = HOST_OPERATIONS.with(|slot| slot.get()) else {
        set_host_error("Host operations unavailable".into());
        return std::ptr::null_mut();
    };
    if without_typed_decode_scope(|| (ops.retain)(handle)) == 0 {
        if trace_wire() {
            eprintln!("from_borrowed: retain failed handle={handle}");
        }
        set_host_error("Unable to retain host JSON value".into());
        return std::ptr::null_mut();
    }
    match host_value_from_owned_handle(handle) {
        Some(value) => thaw_json_track_arena_owned_root(leak(materialize_native_wrapper(value))),
        None => std::ptr::null_mut(),
    }
}

/// Owns the raw receiver word used by deferred non-arrow `this` validation.
/// The three arena words are `[kind, word, owner_box]`.
///
/// # Safety
/// For tag 7, `word` must be null or point to a valid `Value`; tags 5, 6, and 9
/// must contain native words with valid provenance for their eventual consumer.
/// Callers that let the payload escape an invocation must enable arena tracing.
#[no_mangle]
pub unsafe extern "C" fn thaw_non_arrow_receiver_new(kind: u8, word: u64) -> *mut u64 {
    let payload = thaw_arena::thaw_arena_alloc(3 * std::mem::size_of::<u64>(), 8).cast::<u64>();
    if payload.is_null() {
        set_host_error("Unable to retain non-arrow receiver".into());
        return std::ptr::null_mut();
    }
    unsafe { std::ptr::write_bytes(payload, 0, 3) };

    let (kind, word, owner) = match kind {
        0 | 1 => (kind, 0, std::ptr::null_mut()),
        2..=6 | 9 => (kind, word, std::ptr::null_mut()),
        7 => {
            if word == 0 {
                set_host_error("Invalid JSON receiver pointer".into());
                return std::ptr::null_mut();
            }
            let source = word as *const Value;
            let value = unsafe { &*source };
            let nullish_kind = match value {
                Value::Host(lease) => match host_query(lease, 5) {
                    Some(undefined) if undefined == "1" => Some(0),
                    Some(_) => match host_query(lease, 6) {
                        Some(nullish) if nullish == "1" => Some(1),
                        Some(_) => None,
                        None => return std::ptr::null_mut(),
                    },
                    None => return std::ptr::null_mut(),
                },
                value if is_napi_undefined(value) => Some(0),
                Value::Null => Some(1),
                _ => None,
            };
            if let Some(kind) = nullish_kind {
                (kind, 0, std::ptr::null_mut())
            } else {
                let owned = thaw_json_track_arena_owned_root(leak(value.clone()));
                if owned.is_null() {
                    return std::ptr::null_mut();
                }
                (7, owned as u64, std::ptr::null_mut())
            }
        }
        8 => {
            if word == 0 {
                set_host_error("Invalid host receiver handle".into());
                return std::ptr::null_mut();
            }
            let Some(ops) = HOST_OPERATIONS.with(|slot| slot.get()) else {
                set_host_error("Host operations unavailable".into());
                return std::ptr::null_mut();
            };
            if without_typed_decode_scope(|| (ops.retain)(word)) == 0 {
                set_host_error("Unable to retain host receiver".into());
                return std::ptr::null_mut();
            }
            let lease = Rc::new(HostLease {
                handle: word,
                release: ops.release,
                error_frame: Default::default(),
            });
            match host_query(&lease, 5) {
                Some(undefined) if undefined == "1" => {
                    unsafe { thaw_json_destroy(leak(Value::Host(lease))) };
                    (0, 0, std::ptr::null_mut())
                }
                Some(_) => match host_query(&lease, 6) {
                    Some(nullish) if nullish == "1" => {
                        unsafe { thaw_json_destroy(leak(Value::Host(lease))) };
                        (1, 0, std::ptr::null_mut())
                    }
                    Some(_) => {
                        let owner = thaw_json_track_arena_owned_root(leak(Value::Host(lease)));
                        if owner.is_null() {
                            return std::ptr::null_mut();
                        }
                        (8, word, owner)
                    }
                    None => {
                        unsafe { thaw_json_destroy(leak(Value::Host(lease))) };
                        return std::ptr::null_mut();
                    }
                },
                None => {
                    unsafe { thaw_json_destroy(leak(Value::Host(lease))) };
                    return std::ptr::null_mut();
                }
            }
        }
        _ => {
            set_host_error("Invalid non-arrow receiver kind".into());
            return std::ptr::null_mut();
        }
    };

    unsafe {
        payload.write(kind as u64);
        payload.add(1).write(word);
        payload.add(2).write(owner as u64);
    }
    payload
}

/// Drops the host lease a kind-8 receiver payload holds (it is otherwise released only at the next arena reset,
/// which a microtask-only chain never reaches). Only for a callback whose body cannot keep the receiver.
///
/// # Safety
/// `payload` must be null or a payload made by `thaw_non_arrow_receiver_new` that no longer runs.
#[no_mangle]
pub unsafe extern "C" fn thaw_non_arrow_receiver_release(payload: *mut u64) {
    if payload.is_null() || unsafe { payload.read() } != 8 {
        return;
    }
    let owner = unsafe { payload.add(2).read() } as *mut Value;
    if !owner.is_null() {
        unsafe {
            payload.add(2).write(0);
            thaw_json_destroy(owner);
        }
    }
}

fn host_key_json(key: &[u8]) -> CString {
    // The compiler spells `Symbol.<wellKnown>` as the `\x1f@@name` sentinel string; a live handle needs the Symbol.
    const WELL_KNOWN: [&str; 15] = [
        "asyncDispose",
        "asyncIterator",
        "dispose",
        "hasInstance",
        "isConcatSpreadable",
        "iterator",
        "match",
        "matchAll",
        "replace",
        "search",
        "species",
        "split",
        "toPrimitive",
        "toStringTag",
        "unscopables",
    ];
    if let Some(name) = key
        .strip_prefix(b"\x1f@@")
        .and_then(|name| std::str::from_utf8(name).ok())
    {
        if WELL_KNOWN.contains(&name) {
            return CString::new(format!("{{\"symbol\":\"{name}\"}}")).expect("no NUL");
        }
    }
    let mut encoded = Vec::new();
    write_json_string(key, &mut encoded);
    CString::new(encoded).expect("escaped property key contains no NUL")
}

fn host_get_property(lease: &HostLease, key: &[u8]) -> Value {
    let value = host_get_property_raw(lease, key);
    // A native regex path reads an `any` receiver through its wrapper key; a live engine RegExp
    // (`new RegExp(..)` stored in `any[]`) answers with the same three fields.
    if key == b"__thaw_regexp__" {
        let fields: Vec<(Vec<u8>, Value)> = [b"source".as_slice(), b"flags", b"lastIndex"]
            .iter()
            .map(|name| (name.to_vec(), host_get_property_raw(lease, name)))
            .collect();
        if matches!(fields[0].1, Value::String(_) | Value::Wtf8(_)) {
            return Value::shared_object(fields.into_iter().collect());
        }
    }
    // The factory-built Error of a user subclass reports the plain `Error` name; the native Error it
    // stands for knows its own.
    if key == b"name" && matches!(&value, Value::String(name) if name.as_str() == "Error") {
        if let Some(error) = native_error_for_lease(lease) {
            let name = unsafe { thaw_error_name(error) };
            if !name.is_null() {
                return Value::String(to_str(name).into());
            }
        }
    }
    value
}

fn host_get_property_raw(lease: &HostLease, key: &[u8]) -> Value {
    let Some(ops) = HOST_OPERATIONS.with(|slot| slot.get()) else {
        set_host_error("Host operations unavailable".into());
        return Value::Null;
    };
    // JSON-string escaping preserves NUL and lone UTF-16 surrogates across
    // the C boundary; the host parses this as one exact property key.
    let key_json = host_key_json(key);
    let read = without_typed_decode_scope(|| match HOST_PRIMITIVE_GET.get() {
        Some(get) => get(lease.handle, key_json.as_ptr()),
        None => {
            let result = (ops.get)(lease.handle, key_json.as_ptr());
            HostPrimitiveResult {
                tag: 0,
                handle: result.value,
                number: 0.0,
                error: result.error,
            }
        }
    });
    let (handle, error) = match read.tag {
        1 => return number_value(read.number),
        2 => return Value::Bool(read.number != 0.0),
        3 => return Value::Null,
        4 => return napi_undefined_value(),
        _ => (read.handle, read.error),
    };
    if !error.is_null() {
        let message = to_str(error);
        unsafe { thaw_arena::destroy_string(error.cast_mut()) };
        set_host_error(message);
        return Value::Null;
    }
    host_value_from_owned_handle(handle).unwrap_or_else(|| {
        set_host_error("Invalid host value handle".into());
        Value::Null
    })
}

fn host_set_property(lease: &HostLease, key: &[u8], value: &Value) {
    let Some(ops) = HOST_OPERATIONS.with(|slot| slot.get()) else {
        set_host_error("Host operations unavailable".into());
        return;
    };
    let key_json = host_key_json(key);
    let graph = thaw_json_graph_encode(value as *const Value);
    if graph.is_null() {
        set_host_error("Unable to encode host assignment".into());
        return;
    }
    if unsafe { *graph.cast::<u8>() } == 2 {
        set_host_error(to_str(graph));
        unsafe { thaw_arena::destroy_string(graph.cast_mut()) };
        return;
    }
    let result = without_typed_decode_scope(|| (ops.set)(lease.handle, key_json.as_ptr(), graph));
    unsafe { thaw_arena::destroy_string(graph.cast_mut()) };
    if !result.error.is_null() {
        let error = to_str(result.error);
        unsafe { thaw_arena::destroy_string(result.error.cast_mut()) };
        set_host_error(error);
    }
}

fn host_property_predicate(lease: &HostLease, key: &[u8], operation: u8) -> bool {
    let Some(ops) = HOST_OPERATIONS.with(|slot| slot.get()) else {
        set_host_error("Host operations unavailable".into());
        return false;
    };
    let key_json = host_key_json(key);
    let result =
        without_typed_decode_scope(|| (ops.predicate)(lease.handle, key_json.as_ptr(), operation));
    if !result.error.is_null() {
        let error = to_str(result.error);
        unsafe { thaw_arena::destroy_string(result.error.cast_mut()) };
        set_host_error(error);
        return false;
    }
    result.value != 0
}

fn host_enumerate_values(lease: &HostLease, operation: u8) -> Vec<Slot> {
    let Some(ops) = HOST_OPERATIONS.with(|slot| slot.get()) else {
        set_host_error("Host operations unavailable".into());
        return Vec::new();
    };
    let result = without_typed_decode_scope(|| (ops.enumerate)(lease.handle, operation));
    if !result.error.is_null() {
        let error = to_str(result.error);
        unsafe { thaw_arena::destroy_string(result.error.cast_mut()) };
        set_host_error(error);
        return Vec::new();
    }
    if result.value.is_null() {
        set_host_error("Host enumeration returned no value".into());
        return Vec::new();
    }
    let decoded = thaw_json_graph_decode(result.value);
    unsafe { thaw_arena::destroy_string(result.value.cast_mut()) };
    let invalid = thaw_json_take_graph_error() != 0;
    let decoded = unsafe { consume_owned_json_value(decoded) };
    if invalid {
        set_host_error("Invalid host enumeration graph".into());
        return Vec::new();
    }
    decoded.as_array().cloned().unwrap_or_else(|| {
        set_host_error("Invalid host enumeration result".into());
        Vec::new()
    })
}

/// Copies a real host Map's entry pairs or Set's values into an owned root
/// array. Operations 10/11 use captured collection intrinsics and iterator
/// `next`, so this also authenticates the host value without user overrides.
#[no_mangle]
pub unsafe extern "C" fn thaw_json_host_collection_snapshot(
    value: *const Value,
    expected_kind: u8,
) -> *mut Value {
    let Some(lease) = (unsafe { value.as_ref() }).and_then(|value| match value {
        Value::Host(lease) => Some(lease),
        _ => None,
    }) else {
        set_host_error("\u{1}TypeError\u{1}Expected a JavaScript Map or Set".into());
        return std::ptr::null_mut();
    };
    let (kind, operation) = match expected_kind {
        1 => ("map", 10),
        2 => ("set", 11),
        _ => {
            set_host_error("\u{1}TypeError\u{1}Invalid JavaScript collection kind".into());
            return std::ptr::null_mut();
        }
    };

    if let Some(actual) = host_query(lease, 24) {
        if HOST_ERROR.with(|error| error.borrow().is_some()) {
            return std::ptr::null_mut();
        }
        if !actual.is_empty() && actual != kind {
            set_host_error(format!(
                "\u{1}TypeError\u{1}Expected a JavaScript {}",
                kind.to_uppercase()
            ));
            return std::ptr::null_mut();
        }
    } else if HOST_ERROR.with(|error| error.borrow().is_some()) {
        return std::ptr::null_mut();
    }

    let items = host_enumerate_values(lease, operation);
    if HOST_ERROR.with(|error| error.borrow().is_some()) {
        return std::ptr::null_mut();
    }
    track_typed_decode_child(leak(Value::shared_array(items)))
}

fn drop_preserving_host_error<T>(value: T) {
    let original_host_error = HOST_ERROR.with(|error| error.borrow_mut().take());
    drop(value);
    HOST_ERROR.with(|error| *error.borrow_mut() = original_host_error);
}

fn host_enumerable_entries(lease: &HostLease) -> Vec<(Vec<u8>, Value)> {
    let mut entries = Vec::new();
    let mut original_host_error = None;
    for pair in host_enumerate_values(lease, 0) {
        if HOST_ERROR.with(|error| error.borrow().is_some()) {
            break;
        }
        let Value::Host(pair) = pair.into_value() else {
            set_host_error("Invalid host entry pair".into());
            break;
        };
        let key = host_get_property(&pair, b"0");
        if HOST_ERROR.with(|error| error.borrow().is_some()) {
            original_host_error = HOST_ERROR.with(|error| error.borrow_mut().take());
            drop_preserving_host_error(pair);
            break;
        }
        let key_text = thaw_json_as_string(&key as *const Value as *mut Value);
        if HOST_ERROR.with(|error| error.borrow().is_some()) {
            unsafe { thaw_arena::destroy_string(key_text.cast_mut()) };
            original_host_error = HOST_ERROR.with(|error| error.borrow_mut().take());
            drop_preserving_host_error(pair);
            break;
        }
        let key = canonical_key(unsafe { CStr::from_ptr(key_text) }.to_bytes());
        unsafe { thaw_arena::destroy_string(key_text.cast_mut()) };
        let value = host_get_property(&pair, b"1");
        if HOST_ERROR.with(|error| error.borrow().is_some()) {
            original_host_error = HOST_ERROR.with(|error| error.borrow_mut().take());
            drop_preserving_host_error(pair);
            break;
        }
        entries.push((key, value));
    }
    if let Some(original) =
        original_host_error.or_else(|| HOST_ERROR.with(|error| error.borrow_mut().take()))
    {
        entries.clear();
        HOST_ERROR.with(|error| *error.borrow_mut() = Some(original));
    }
    entries
}

fn host_query(lease: &HostLease, operation: u8) -> Option<String> {
    host_query_handle(lease.handle, operation)
}

fn host_query_handle(handle: u64, operation: u8) -> Option<String> {
    let Some(ops) = HOST_OPERATIONS.with(|slot| slot.get()) else {
        set_host_error("Host operations unavailable".into());
        return None;
    };
    let result = without_typed_decode_scope(|| (ops.query)(handle, operation));
    if !result.error.is_null() {
        let error = to_str(result.error);
        unsafe { thaw_arena::destroy_string(result.error.cast_mut()) };
        set_host_error(error);
        return None;
    }
    if result.value.is_null() {
        set_host_error("Host query returned no value".into());
        return None;
    }
    let value = to_str(result.value);
    unsafe { thaw_arena::destroy_string(result.value.cast_mut()) };
    Some(value)
}

pub(crate) struct SharedValue<T> {
    data: UnsafeCell<T>,
    napi_lease: RefCell<Option<Rc<NapiLease>>>,
}

impl<T> SharedValue<T> {
    fn get(&self) -> *mut T {
        self.data.get()
    }
}

impl<T> Drop for SharedValue<T> {
    fn drop(&mut self) {
        let key = self as *const Self as usize;
        native_links::forget(key);
        // A removal hashes the key even from an empty table; most programs never fill these.
        let _ = PROTOTYPES.try_with(|table| {
            let previous = {
                let mut table = table.borrow_mut();
                if table.is_empty() {
                    None
                } else {
                    table.remove(&key)
                }
            };
            drop(previous);
        });
        let _ = ARRAY_HOLES.try_with(|holes| {
            let mut holes = holes.borrow_mut();
            if !holes.is_empty() {
                holes.remove(&key);
            }
        });
        let _ = WRAPPER_BRANDS.try_with(|brands| {
            let mut brands = brands.borrow_mut();
            if !brands.is_empty() {
                brands.remove(&key);
            }
        });
        let _ = GRAPH_PLAIN_OBJECTS.try_with(|objects| {
            let mut objects = objects.borrow_mut();
            if !objects.is_empty() {
                objects.remove(&key);
            }
        });
        let _ = DETACHED_HANDLE_MARKERS.try_with(|markers| {
            let mut markers = markers.borrow_mut();
            if !markers.is_empty() {
                markers.remove(&key);
            }
        });
        unsafe { thaw_object_clear_state(key as *const u8) };
    }
}

unsafe extern "C" {
    fn thaw_object_clear_state(object: *const u8);
    fn thaw_object_state(object: *const u8, query: u8) -> bool;
    fn thaw_object_set_state(object: *const u8, operation: u8) -> bool;
}

/// Thaw's own dynamic (`Json`/`any`-typed) value representation --
/// deliberately *not* `serde_json::Value` (an earlier version of this
/// file used that directly, see git history): a plain owned tree gives
/// every nested read a fresh deep copy (`Value::clone`), which silently
/// diverges from real JS reference semantics the moment a nested object/
/// array is read into a local and mutated (`const inner = obj.c; inner.d
/// = false;` never reached back into `obj.c.d`, a long-standing tracked
/// gap). Only `Array`/`Object` carry a `Rc<UnsafeCell<...>>` -- a
/// scalar (`Null`/`Bool`/`Number`/`BigInt`/`String`) stays a plain value (real JS
/// primitives are values, not references, so this isn't a divergence to
/// fix). `#[derive(Clone)]` on this enum is exactly the "shallow, shares
/// the same container" clone `Rc::clone` already gives `Array`/`Object`,
/// so every existing `.clone()` call site that reads a nested value
/// keeps compiling unchanged and now means "share", not "deep-copy" --
/// see `thaw_json_clone` for the one place that still needs a real,
/// independent recursive copy (`structuredClone`'s own contract).
#[derive(Clone)]
pub(crate) enum Value {
    Null,
    Bool(bool),
    Number(serde_json::Number),
    /// Canonical signed decimal integer; unlike a JSON number, never passes through f64.
    BigInt(String),
    String(Text),
    /// A string containing at least one lone UTF-16 surrogate, held as
    /// WTF-8 bytes (a Rust `String` cannot represent it). Only ever
    /// produced from a native string crossing into JSON; serde_json is
    /// bypassed when serializing it (see `write_json_value`).
    Wtf8(Vec<u8>),
    Array(SharedArray),
    Object(SharedObject),
    Host(Rc<HostLease>),
    /// A native byte view (Buffer, Uint8Array, ArrayBuffer, DataView) shared with the
    /// compiled code: reads and writes alias the original store.
    Bytes(Rc<BytesRef>),
}

/// A container element. Scalars that cost nothing to copy sit in the container; anything else is a shared cell, so a
/// handle on it needs no copy.
#[derive(Clone)]
pub(crate) enum Slot {
    Inline(Value),
    Cell(Rc<Value>),
}
impl std::ops::Deref for Slot {
    type Target = Value;
    fn deref(&self) -> &Value {
        match self {
            Self::Inline(value) => value,
            Self::Cell(cell) => cell,
        }
    }
}
/// Writing to an element copies a cell that is also held elsewhere, so an element stays an independent value.
impl std::ops::DerefMut for Slot {
    fn deref_mut(&mut self) -> &mut Value {
        match self {
            Self::Inline(value) => value,
            Self::Cell(cell) => Rc::make_mut(cell),
        }
    }
}
impl FromIterator<Value> for Vec<Slot> {
    fn from_iter<I: IntoIterator<Item = Value>>(values: I) -> Self {
        values.into_iter().map(Slot::from).collect()
    }
}
impl Slot {
    /// Moves the value out; copies it only while its cell is still shared.
    pub(crate) fn into_value(self) -> Value {
        match self {
            Self::Inline(value) => value,
            Self::Cell(cell) => Rc::try_unwrap(cell).unwrap_or_else(|shared| (*shared).clone()),
        }
    }

    /// Whether something besides its container holds this element.
    fn is_shared(&self) -> bool {
        matches!(self, Self::Cell(cell) if Rc::strong_count(cell) > 1)
    }
}
impl From<Value> for Slot {
    fn from(value: Value) -> Self {
        match value {
            Value::Null | Value::Bool(_) | Value::Number(_) => Self::Inline(value),
            _ => Self::Cell(Rc::new(value)),
        }
    }
}

/// Pins the native view record while any Json value refers to it.
pub(crate) struct BytesRef {
    record: *const u8,
    _root: thaw_arena::ArenaRoot,
    /// The element kind (`TypedKind` code) of a native typed array crossing to thaw-js, 0 for the byte kinds. Such a
    /// value only exists to be written as a graph node (aliasing the store); it never lives in `any` data.
    typed: u8,
}

unsafe extern "C" {
    fn thaw_bytes_clone_kind(buffer: *const u8) -> *mut u8;
    fn thaw_typed_slice(buffer: *const u8, start: f64, end: f64, kind: f64) -> *mut u8;
    fn thaw_typed_alloc(n: f64, kind: f64) -> *mut u8;
    fn thaw_bytes_alloc(size: f64) -> *mut u8;
    fn thaw_arraybuffer_alloc(size: f64) -> *mut u8;
    fn thaw_sab_share(buffer: *const u8) -> f64;
    fn thaw_typed_view(source: *const u8, byte_offset: f64, length: f64, kind: f64) -> *mut u8;
    fn thaw_sab_share_ptr(ptr: *const u8) -> f64;
    fn thaw_sab_from_id(id: f64) -> *mut u8;
    fn thaw_bytes_as_u8(buffer: *mut u8) -> *mut u8;
    fn thaw_bytes_from_external(
        store_data: *mut u8,
        store_len: usize,
        offset: usize,
        len: usize,
        kind: u8,
        js: u64,
    ) -> *mut u8;
    fn thaw_bytes_console_info(buffer: *const u8, field: f64) -> f64;
    fn thaw_bytes_data(buffer: *const u8) -> *mut u8;
    fn thaw_bytes_byte_offset(buffer: *const u8) -> f64;
    fn thaw_bytes_buffer(buffer: *const u8) -> *mut u8;
    fn thaw_bytes_console_target(buffer: *const u8) -> *mut u8;
}

impl BytesRef {
    /// The inspector node of a native typed array (`Int32Array(3) [ 1, 2, 3 ]`), read from its element kind.
    fn typed_node(&self) -> crate::inspect::Node {
        let name = self.typed_name();
        let items = (0..self.len())
            .filter_map(|index| self.typed_elem(index))
            .map(|elem| match elem {
                Ok(n) => crate::inspect::Node::Number(n),
                Err(digits) => crate::inspect::Node::BigInt(digits),
            })
            .collect();
        crate::inspect::Node::Typed {
            name: name.into(),
            items,
            extra: Vec::new(),
        }
    }

    /// The class name of a native typed array (`Int32Array`).
    fn typed_name(&self) -> &'static str {
        match self.typed {
            1 => "Int8Array",
            2 => "Uint8ClampedArray",
            3 => "Int16Array",
            4 => "Uint16Array",
            5 => "Int32Array",
            6 => "Uint32Array",
            7 => "Float32Array",
            8 => "Float64Array",
            9 => "BigInt64Array",
            10 => "BigUint64Array",
            _ => "Float16Array",
        }
    }

    /// Element width in bytes (1 for the byte kinds).
    fn width(&self) -> usize {
        match self.typed {
            0..=2 => 1,
            3 | 4 | 11 => 2,
            5..=7 => 4,
            _ => 8,
        }
    }

    /// Element `index` of a native typed array (`None` out of range): a number, or `Err(decimal)` for a BigInt kind.
    fn typed_elem(&self, index: usize) -> Option<Result<f64, String>> {
        let data = unsafe { thaw_bytes_data(self.record) };
        if data.is_null() || index >= self.len() {
            return None;
        }
        // SAFETY: `index < len` elements of `width` bytes lie inside the view.
        let at = unsafe { data.add(index * self.width()) };
        unsafe {
            Some(match self.typed {
                1 => Ok(f64::from(at.cast::<i8>().read_unaligned())),
                2 => Ok(f64::from(at.read_unaligned())),
                3 => Ok(f64::from(at.cast::<i16>().read_unaligned())),
                4 => Ok(f64::from(at.cast::<u16>().read_unaligned())),
                5 => Ok(f64::from(at.cast::<i32>().read_unaligned())),
                6 => Ok(f64::from(at.cast::<u32>().read_unaligned())),
                7 => Ok(f64::from(at.cast::<f32>().read_unaligned())),
                8 => Ok(at.cast::<f64>().read_unaligned()),
                9 => Err(at.cast::<i64>().read_unaligned().to_string()),
                10 => Err(at.cast::<u64>().read_unaligned().to_string()),
                _ => Ok(half_bits_to_f64(at.cast::<u16>().read_unaligned())),
            })
        }
    }

    /// `typed[index] = bigint` for the BigInt64/BigUint64 kinds (wrapped to 64 bits).
    fn typed_store_big(&self, index: usize, value: i128) {
        let data = unsafe { thaw_bytes_data(self.record) };
        if data.is_null() || index >= self.len() || !matches!(self.typed, 9 | 10) {
            return;
        }
        // SAFETY: `index < len` 8-byte elements lie inside the view.
        unsafe {
            data.add(index * 8)
                .cast::<u64>()
                .write_unaligned(value as u64)
        };
    }

    /// `typed[index] = number` with the element conversion (out of range ignored; BigInt kinds and Float16 not written).
    fn typed_store(&self, index: usize, number: f64) {
        let data = unsafe { thaw_bytes_data(self.record) };
        if data.is_null() || index >= self.len() {
            return;
        }
        let wrap = |bits: i32| {
            if number.is_finite() {
                number.trunc().rem_euclid(2f64.powi(bits)) as u64
            } else {
                0
            }
        };
        // SAFETY: `index < len` elements of `width` bytes lie inside the view.
        let at = unsafe { data.add(index * self.width()) };
        unsafe {
            match self.typed {
                1 => at.write_unaligned(wrap(8) as u8),
                2 => at.write_unaligned(if number.is_nan() {
                    0
                } else {
                    number.clamp(0.0, 255.0).round_ties_even() as u8
                }),
                3 | 4 => at.cast::<u16>().write_unaligned(wrap(16) as u16),
                5 | 6 => at.cast::<u32>().write_unaligned(wrap(32) as u32),
                7 => at.cast::<f32>().write_unaligned(number as f32),
                8 => at.cast::<f64>().write_unaligned(number),
                _ => {}
            }
        }
    }

    fn len(&self) -> usize {
        unsafe { thaw_bytes_console_info(self.record, 1.0) as usize }
    }
    /// 0 Buffer, 1 ArrayBuffer, 2 DataView, 3 Uint8Array.
    fn kind(&self) -> u8 {
        unsafe { thaw_bytes_console_info(self.record, 0.0) as u8 }
    }
    /// A `SharedArrayBuffer` (kind 1 with the shared store flag).
    fn is_shared(&self) -> bool {
        unsafe { thaw_bytes_console_info(self.record, 8.0) != 0.0 }
    }
    #[allow(clippy::mut_from_ref)]
    fn bytes(&self) -> &mut [u8] {
        let (data, len) = (
            unsafe { thaw_bytes_data(self.record) },
            self.len() * self.width(),
        );
        if data.is_null() {
            &mut []
        } else {
            unsafe { std::slice::from_raw_parts_mut(data, len) }
        }
    }
}

thread_local! {
    /// Byte stores handed to thaw-js by reference (`{"x": ...}` graph nodes), keyed by pin id: the entry keeps
    /// the native store alive (its arena root) until the JS store that aliases it drops (`thaw_bytes_unpin`).
    static BYTES_PINS: RefCell<HashMap<u64, Rc<BytesRef>>> = RefCell::new(HashMap::new());
    static NEXT_BYTES_PIN: Cell<u64> = const { Cell::new(1) };
}

/// Pins `bytes` and returns the id thaw-js passes back to `thaw_bytes_unpin`.
fn pin_bytes(bytes: &Rc<BytesRef>) -> u64 {
    let id = NEXT_BYTES_PIN.with(|next| next.replace(next.get() + 1));
    BYTES_PINS.with(|pins| pins.borrow_mut().insert(id, Rc::clone(bytes)));
    id
}

/// thaw-js dropped (or detached) the store aliasing pin `id`: release the native store. An unknown id is ignored.
#[no_mangle]
pub extern "C" fn thaw_bytes_unpin(id: u64) {
    // Dropped after the borrow ends: releasing the arena root may re-enter this module.
    // At thread exit the pin table may already be destroyed (a JS realm dropped by another TLS destructor still
    // unpins here): nothing is left to release then, and panicking in an `extern "C"` fn would abort.
    let released = BYTES_PINS
        .try_with(|pins| pins.borrow_mut().remove(&id))
        .ok()
        .flatten();
    drop(released);
}

/// The number of byte stores currently pinned for thaw-js (leak checks).
#[no_mangle]
pub extern "C" fn thaw_bytes_pin_count() -> u64 {
    BYTES_PINS.with(|pins| pins.borrow().len() as u64)
}

/// The fields of the wire node of a pinned byte store (`p`, `sl`, `o`, `l`, `k`, `pin`, `u`, `sh`): the whole store's
/// address and length, the view's offset and length in it, its kind (0 Buffer, 1 ArrayBuffer, 2 DataView, 3 Uint8Array,
/// 16 + element kind for a typed array), the pin, the unpin function and the share function of a SharedArrayBuffer.
fn bytes_node_fields(bytes: &Rc<BytesRef>) -> [(&'static str, usize); 8] {
    let (whole, offset, length) = unsafe {
        (
            thaw_bytes_buffer(bytes.record),
            thaw_bytes_byte_offset(bytes.record) as usize,
            bytes.len(),
        )
    };
    let (store, store_len) = if whole.is_null() {
        (std::ptr::null_mut(), 0)
    } else {
        unsafe {
            (
                thaw_bytes_data(whole),
                thaw_bytes_console_info(whole, 1.0) as usize,
            )
        }
    };
    let pin = pin_bytes(bytes);
    // A SharedArrayBuffer's store is shared by id when thaw-js copies the value into a message (`"sh"`: the share function).
    let share = if !whole.is_null() && unsafe { thaw_bytes_console_info(whole, 7.0) } != 0.0 {
        thaw_sab_share_ptr as unsafe extern "C" fn(*const u8) -> f64 as usize
    } else {
        0
    };
    // A native typed array is `k` 16 + its element kind, with `l` counting elements.
    let kind = if bytes.typed != 0 {
        16 + bytes.typed
    } else {
        bytes.kind()
    };
    [
        ("p", store as usize),
        ("sl", store_len),
        ("o", offset),
        ("l", length),
        ("k", usize::from(kind)),
        ("pin", pin as usize),
        ("u", thaw_bytes_unpin as extern "C" fn(u64) as usize),
        ("sh", share),
    ]
}

/// The graph wire node of a pinned byte store: `{"x":{"p","sl","o","l","k","pin"}}` (see [`bytes_node_fields`]).
fn write_bytes_node(bytes: &Rc<BytesRef>, out: &mut Vec<u8>) {
    let fields = bytes_node_fields(bytes)
        .iter()
        .map(|(name, number)| format!("\"{name}\":{number}"))
        .collect::<Vec<_>>()
        .join(",");
    out.extend_from_slice(format!("{{\"x\":{{{fields}}}}}").as_bytes());
}

/// A byte view as a thaw-js call argument: `{"__thaw_tjs_bytes__": {"k": <kind name>, "x": {..}}}`, the program's store
/// aliased in place and pinned (not copied), so the same view is the same object every time it crosses.
fn bytes_call_argument(bytes: &Rc<BytesRef>) -> Value {
    let name = match (bytes.typed, bytes.kind()) {
        (0, 0) => "Buffer",
        (0, 1) => "ArrayBuffer",
        (0, 2) => "DataView",
        _ => "Uint8Array",
    };
    let node = bytes_node_fields(bytes)
        .iter()
        .map(|(field, number)| (field.as_bytes().to_vec(), number_value(*number as f64)))
        .collect();
    Value::shared_object(Fields::from([(
        b"__thaw_tjs_bytes__".to_vec(),
        Value::shared_object(Fields::from([
            (b"k".to_vec(), Value::String(name.into())),
            (b"x".to_vec(), Value::shared_object(node)),
        ])),
    )]))
}

thread_local! {
    /// Native views over a thaw-js store (`{"xj":...}` result nodes): the view record, the thaw-js release function and
    /// the pin id. When the record is reclaimed the pin is released so thaw-js may free the store.
    static EXTERNAL_VIEWS: RefCell<Vec<(usize, extern "C" fn(u64), u64)>> = const { RefCell::new(Vec::new()) };
}

fn release_external_views(tracing: bool) {
    let released: Vec<_> = EXTERNAL_VIEWS.with(|views| {
        let mut views = views.borrow_mut();
        let (dead, live): (Vec<_>, Vec<_>) = std::mem::take(&mut *views)
            .into_iter()
            .partition(|&(record, _, _)| !tracing || thaw_arena::was_reclaimed(record));
        *views = live;
        dead
    });
    for (_, release, pin) in released {
        release(pin);
    }
}

/// A fresh native byte value holding `bytes`: a Buffer, or the `ArrayBuffer` / `Uint8Array` named by a wire `k`.
fn native_bytes_of_kind(bytes: &[u8], kind: Option<&str>) -> Option<Value> {
    let record = unsafe {
        match kind {
            Some("ArrayBuffer") => thaw_arraybuffer_alloc(bytes.len() as f64),
            Some("Uint8Array") => thaw_bytes_as_u8(thaw_bytes_alloc(bytes.len() as f64)),
            _ => thaw_bytes_alloc(bytes.len() as f64),
        }
    };
    if record.is_null() {
        return None;
    }
    let data = unsafe { thaw_bytes_data(record) };
    if !data.is_null() {
        unsafe { std::ptr::copy_nonoverlapping(bytes.as_ptr(), data, bytes.len()) };
    }
    Some(Value::Bytes(Rc::new(BytesRef {
        record,
        _root: thaw_arena::ArenaRoot::new(record as usize),
        typed: 0,
    })))
}

/// A native view over the thaw-js store described by an `xj` node (no copy), pinned until its record is reclaimed.
fn external_bytes_value(node: &Fields) -> Option<Value> {
    let number = |name: &str| node.get(name.as_bytes()).and_then(|v| v.as_f64());
    let (ptr, store_len, offset, len, kind, pin, release) = (
        number("p")? as usize,
        number("sl")? as usize,
        number("o")? as usize,
        number("l")? as usize,
        number("k")? as u8,
        number("pin")? as u64,
        number("u")? as usize,
    );
    if ptr == 0 || release == 0 {
        return None;
    }
    // SAFETY: the address of an `extern "C" fn(u64)` written by this process.
    let release: extern "C" fn(u64) = unsafe { std::mem::transmute(release) };
    let record =
        unsafe { thaw_bytes_from_external(ptr as *mut u8, store_len, offset, len, kind, pin) };
    let typed = kind.saturating_sub(16);
    if record.is_null() {
        release(pin);
        return None;
    }
    thaw_arena::register_reset_hook(release_external_views);
    EXTERNAL_VIEWS.with(|views| views.borrow_mut().push((record as usize, release, pin)));
    Some(Value::Bytes(Rc::new(BytesRef {
        record,
        _root: thaw_arena::ArenaRoot::new(record as usize),
        typed,
    })))
}

/// A copy of a `Bytes` value with its own store and the same kind (`structuredClone`).
pub(crate) fn clone_bytes_value(bytes: &BytesRef) -> Value {
    let record = if bytes.typed != 0 {
        unsafe { thaw_typed_slice(bytes.record, 0.0, f64::INFINITY, f64::from(bytes.typed)) }
    } else {
        unsafe { thaw_bytes_clone_kind(bytes.record) }
    };
    if record.is_null() {
        return Value::Null;
    }
    Value::Bytes(Rc::new(BytesRef {
        record,
        _root: thaw_arena::ArenaRoot::new(record as usize),
        typed: bytes.typed,
    }))
}

/// The `TypedKind` code of a typed array class name (`Float16Array` is not copied here: no half-float encoder).
fn typed_code_of_name(name: &str) -> Option<u8> {
    Some(match name {
        "Int8Array" => 1,
        "Uint8ClampedArray" => 2,
        "Int16Array" => 3,
        "Uint16Array" => 4,
        "Int32Array" => 5,
        "Uint32Array" => 6,
        "Float32Array" => 7,
        "Float64Array" => 8,
        "BigInt64Array" => 9,
        "BigUint64Array" => 10,
        _ => return None,
    })
}

/// Whether a host typed-array probe (`{"n":name,"v":[..]}`) describes a plain-buffer array of a copyable kind.
pub(crate) fn typed_probe_is_copyable(probe: &str) -> bool {
    serde_json::from_str::<serde_json::Value>(probe).is_ok_and(|json| {
        json.get("sab").is_none()
            && json
                .get("n")
                .and_then(|n| n.as_str())
                .and_then(typed_code_of_name)
                .is_some()
    })
}

/// A native typed array holding a copy of the elements of a host typed-array probe.
pub(crate) fn typed_value_from_probe(probe: &str) -> Option<Value> {
    let json = serde_json::from_str::<serde_json::Value>(probe).ok()?;
    let code = typed_code_of_name(json.get("n")?.as_str()?)?;
    let items = json.get("v")?.as_array()?;
    let record = unsafe { thaw_typed_alloc(items.len() as f64, f64::from(code)) };
    if record.is_null() {
        return None;
    }
    let bytes = BytesRef {
        record,
        _root: thaw_arena::ArenaRoot::new(record as usize),
        typed: code,
    };
    for (index, item) in items.iter().enumerate() {
        let text = item.as_str()?;
        match text.strip_suffix('n') {
            Some(digits) => bytes.typed_store_big(index, digits.parse::<i128>().ok()?),
            None => bytes.typed_store(index, text.parse::<f64>().ok()?),
        }
    }
    Some(Value::Bytes(Rc::new(bytes)))
}

/// A fresh `Json` box aliasing the native byte view `record`.
#[no_mangle]
pub extern "C" fn thaw_json_from_bytes(record: *const u8) -> *mut Value {
    if record.is_null() {
        return leak(Value::Null);
    }
    leak(Value::Bytes(Rc::new(BytesRef {
        record,
        _root: thaw_arena::ArenaRoot::new(record as usize),
        typed: 0,
    })))
}

/// A fresh `Json` box aliasing the native typed array `record` of element kind `kind` (`TypedKind` code), which crosses
/// to thaw-js as a typed array over the same store.
#[no_mangle]
pub extern "C" fn thaw_json_from_typed(record: *const u8, kind: f64) -> *mut Value {
    if record.is_null() {
        return leak(Value::Null);
    }
    leak(Value::Bytes(Rc::new(BytesRef {
        record,
        _root: thaw_arena::ArenaRoot::new(record as usize),
        typed: kind as u8,
    })))
}

/// The native typed array record behind a `Bytes` value of element kind `kind`, null for every other value (a thaw-js
/// typed array that crossed by alias, or a native one that went out and came back).
#[no_mangle]
pub extern "C" fn thaw_json_as_typed(value: *const Value, kind: f64) -> *const u8 {
    match unsafe { value.as_ref() } {
        Some(Value::Bytes(bytes)) if bytes.typed == kind as u8 => bytes.record,
        _ => std::ptr::null(),
    }
}

/// The native view record behind a `Bytes` value, null for every other value.
#[no_mangle]
pub extern "C" fn thaw_json_bytes_record(value: *const Value) -> *const u8 {
    match unsafe { value.as_ref() } {
        Some(Value::Bytes(bytes)) => bytes.record,
        // a thaw-js Buffer/Uint8Array (a live-handle method result) is viewed in place, not read per element
        Some(Value::Host(lease)) if engine_is_thaw_js() => {
            host_buffer_view(lease).unwrap_or(std::ptr::null())
        }
        _ => std::ptr::null(),
    }
}

/// The native view record over a thaw-js `Uint8Array`/`Buffer` lease (host query 37: the store pinned until the
/// record is reclaimed), None for any other host value.
fn host_buffer_view(lease: &HostLease) -> Option<*const u8> {
    let text = host_query(lease, 37).filter(|text| text != "null")?;
    let parsed = JsonParser::new(text.as_bytes()).parse()?;
    let node = parsed.as_object()?.get(b"xj".as_slice())?.as_object()?;
    match external_bytes_value(node)? {
        Value::Bytes(bytes) => Some(bytes.record),
        _ => None,
    }
}

/// A branded `{"type":"Buffer","data":[...]}` snapshot (a copy) of a `Bytes` value, for the
/// readers that only know the wrapper shape.
fn bytes_wrapper(value: &Value) -> Option<Value> {
    let Value::Bytes(bytes) = value else {
        return None;
    };
    let data = bytes
        .bytes()
        .iter()
        .map(|&byte| number_value(f64::from(byte)))
        .collect();
    Some(brand_internal_value(Value::shared_object(Fields::from([
        (b"type".to_vec(), Value::String("Buffer".into())),
        (b"data".to_vec(), Value::shared_array(data)),
    ]))))
}

/// What `JSON.stringify` sees for a `Bytes` value: an `ArrayBuffer` / `DataView` has no own
/// enumerable properties (`{}`), every other kind is the Buffer wrapper.
fn bytes_stringify_form(value: &Value) -> Option<Value> {
    // On the thaw-js wire the bytes must arrive (as the Buffer wrapper), not `{}`.
    if !DATE_WIRE.with(Cell::get)
        && matches!(value, Value::Bytes(bytes) if matches!(bytes.kind(), 1 | 2))
    {
        return Some(Value::shared_object(Fields::new()));
    }
    bytes_wrapper(value)
}

fn bytes_to_json_text(bytes: &BytesRef, out: &mut Vec<u8>) {
    // A native typed array stringifies as an object of its elements (`{"0":1,"1":2}`); a non-finite one is `null`.
    if bytes.typed != 0 {
        out.push(b'{');
        if let crate::inspect::Node::Typed { items, .. } = bytes.typed_node() {
            for (index, item) in items.iter().enumerate() {
                if index > 0 {
                    out.push(b',');
                }
                out.extend_from_slice(format!("\"{index}\":").as_bytes());
                match item {
                    crate::inspect::Node::Number(value)
                        if value.is_finite() && value.fract() == 0.0 && value.abs() < 1e15 =>
                    {
                        out.extend_from_slice(format!("{}", *value as i64).as_bytes());
                    }
                    crate::inspect::Node::Number(value) => {
                        match serde_json::Number::from_f64(*value) {
                            Some(number) => {
                                let text = number.to_string();
                                // JS writes a positive exponent as `e+21`.
                                let text = match text.split_once('e') {
                                    Some((mantissa, exponent)) if !exponent.starts_with('-') => {
                                        format!("{mantissa}e+{exponent}")
                                    }
                                    _ => text,
                                };
                                out.extend_from_slice(text.as_bytes());
                            }
                            None => out.extend_from_slice(b"null"),
                        }
                    }
                    other => out.extend_from_slice(format!("{other:?}").as_bytes()),
                }
            }
        }
        out.push(b'}');
        return;
    }
    let data = bytes.bytes();
    let list = |out: &mut Vec<u8>| {
        out.push(b'[');
        for (index, byte) in data.iter().enumerate() {
            if index > 0 {
                out.push(b',');
            }
            out.extend_from_slice(byte.to_string().as_bytes());
        }
        out.push(b']');
    };
    match bytes.kind() {
        0 => {
            out.extend_from_slice(b"{\"type\":\"Buffer\",\"data\":");
            list(out);
            out.push(b'}');
        }
        3 => {
            out.push(b'{');
            for (index, byte) in data.iter().enumerate() {
                if index > 0 {
                    out.push(b',');
                }
                out.extend_from_slice(format!("\"{index}\":{byte}").as_bytes());
            }
            out.push(b'}');
        }
        _ => out.extend_from_slice(b"{}"),
    }
}

impl Value {
    fn shared_array(items: Vec<Slot>) -> Value {
        Value::Array(Rc::new(SharedValue {
            data: UnsafeCell::new(items),
            napi_lease: RefCell::new(None),
        }))
    }

    fn shared_object(fields: Fields) -> Value {
        Self::shared_object_with_lease(fields, None)
    }

    fn shared_object_with_lease(fields: Fields, lease: Option<Rc<NapiLease>>) -> Value {
        Value::Object(Rc::new(SharedValue {
            data: UnsafeCell::new(fields),
            napi_lease: RefCell::new(lease),
        }))
    }

    fn as_array(&self) -> Option<&Vec<Slot>> {
        match self {
            Value::Array(items) => Some(shared_array_ref(items)),
            _ => None,
        }
    }

    #[allow(clippy::mut_from_ref)]
    fn as_array_mut(&self) -> Option<native_links::ArrayMut<'_>> {
        match self {
            Value::Array(items) => Some(shared_array_ref_mut(items)),
            _ => None,
        }
    }

    fn as_object(&self) -> Option<&Fields> {
        match self {
            Value::Object(fields) => Some(shared_object_ref(fields)),
            _ => None,
        }
    }

    #[allow(clippy::mut_from_ref)]
    fn as_object_mut(&self) -> Option<native_links::ObjectMut<'_>> {
        match self {
            Value::Object(fields) => Some(shared_object_ref_mut(fields)),
            _ => None,
        }
    }

    fn as_str(&self) -> Option<&str> {
        match self {
            Value::String(value) => Some(value.as_str()),
            _ => None,
        }
    }

    fn as_bool(&self) -> Option<bool> {
        match self {
            Value::Bool(value) => Some(*value),
            _ => None,
        }
    }

    fn as_f64(&self) -> Option<f64> {
        match self {
            Value::Number(value) => value.as_f64(),
            _ => None,
        }
    }

    fn is_null(&self) -> bool {
        matches!(self, Value::Null)
    }

    fn is_array(&self) -> bool {
        matches!(self, Value::Array(_))
    }

    /// A genuine, independent recursive deep copy -- unlike
    /// `#[derive(Clone)]` (which shares the same `Rc`-backed container),
    /// every `Object`/`Array` node gets its own fresh `Rc<UnsafeCell<...>>`,
    /// so mutating the copy never observably affects the original.
    /// `structuredClone`'s own contract (`thaw_json_clone`).
    fn deep_clone(&self) -> Value {
        structured_clone::clone_value(self, structured_clone::CloneMode::Snapshot)
            .expect("snapshot clone cannot invoke a failing host operation")
    }
}

/// Display uses the same serializer as `JSON.stringify`, including UTF-16 keys.
impl std::fmt::Display for Value {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        begin_stringify();
        let mut bytes = Vec::new();
        write_json_value(self, &mut bytes, None, 0);
        if thaw_json_take_stringify_error() != 0 {
            return Err(std::fmt::Error);
        }
        f.write_str(std::str::from_utf8(&bytes).map_err(|_| std::fmt::Error)?)
    }
}

thread_local! {
    // `Object.create(proto)`/`Object.setPrototypeOf` on a `Json`-typed
    // value record its prototype by shared identity. Same
    // pointer-identity side-table pattern `OBJECT_STATES` (thaw-runtime's
    // `objects.rs`) already uses for `Object.freeze`/`seal` state on
    // fixed-layout objects. Keyed by the *inner* shared container's own
    // address (`Rc::as_ptr`, stable across every alias/clone). Values
    // are owned clones so a prototype stays alive while the child does;
    // SharedValue::drop clears its entry before address reuse.
    static PROTOTYPES: RefCell<PtrMap<Value>> = RefCell::new(PtrMap::default());
    static ARRAY_HOLES: RefCell<HashMap<usize, HashSet<usize>>> = RefCell::new(HashMap::new());
    static ASSIGN_ERROR: Cell<bool> = const { Cell::new(false) };
    static PROTOTYPE_ERROR: Cell<bool> = const { Cell::new(false) };
    static FROM_ENTRIES_ERROR: Cell<bool> = const { Cell::new(false) };
    static PARSE_ERROR: Cell<bool> = const { Cell::new(false) };
    static STRINGIFY_ERROR: Cell<bool> = const { Cell::new(false) };
    /// Set by `thaw_json_stringify_tjs`: a Date-shaped value is written as the thaw-js Date wire node.
    static DATE_WIRE: Cell<bool> = const { Cell::new(false) };
    /// Set by `thaw_json_stringify_tjs`: the identity of each Date object written so far, with its
    /// `__thaw_tjs_id__` (1-based, in first-write order). A Date referenced twice keeps one id.
    static DATE_IDS: RefCell<HashMap<usize, u64>> = RefCell::new(HashMap::new());
    static STRINGIFY_ANCESTORS: RefCell<Vec<(usize, *const Value)>> = const { RefCell::new(Vec::new()) };
    static STRINGIFY_CYCLE_MESSAGE: RefCell<Option<String>> = const { RefCell::new(None) };
    static WRAPPER_BRANDS: RefCell<PtrSet> = RefCell::new(PtrSet::default());
    static GRAPH_PLAIN_OBJECTS: RefCell<PtrSet> = RefCell::new(PtrSet::default());
    // `hdl` markers decoded without HostOperations: branded so they re-encode
    // as `hdl`, but not a projection of the original handle.
    static DETACHED_HANDLE_MARKERS: RefCell<HashSet<usize>> = RefCell::new(HashSet::new());
    static GRAPH_ERROR: Cell<bool> = const { Cell::new(false) };
}

struct StringifyAncestor(Option<usize>);

impl Drop for StringifyAncestor {
    fn drop(&mut self) {
        if let Some(identity) = self.0 {
            STRINGIFY_ANCESTORS.with(|ancestors| {
                let popped = ancestors.borrow_mut().pop();
                debug_assert_eq!(popped.map(|entry| entry.0), Some(identity));
            });
        }
    }
}

fn stringify_ancestor(value: &Value) -> Option<StringifyAncestor> {
    let Some(identity) = object_identity_key(value) else {
        return Some(StringifyAncestor(None));
    };
    let cycle = STRINGIFY_ANCESTORS.with(|ancestors| {
        let ancestors = ancestors.borrow();
        let start = ancestors.iter().position(|entry| entry.0 == identity)?;
        Some(describe_circle(&ancestors[start..], value))
    });
    if let Some(message) = cycle {
        STRINGIFY_ERROR.with(|error| error.set(true));
        STRINGIFY_CYCLE_MESSAGE.with(|slot| {
            let mut slot = slot.borrow_mut();
            if slot.is_none() {
                *slot = Some(message);
            }
        });
        return None;
    }
    STRINGIFY_ANCESTORS.with(|ancestors| ancestors.borrow_mut().push((identity, value)));
    Some(StringifyAncestor(Some(identity)))
}

/// How V8 words `JSON.stringify`'s circular-structure `TypeError`: the cycle's start, up to
/// two following links, an ellipsis when the circle is longer, the last link, and the key
/// that closes it. `links` runs from the re-entered object (empty key) down to the object
/// that holds the back reference; each entry is (constructor name, key leading to it).
fn circle_message(links: &[(String, String)], closing_key: &str) -> String {
    let link = |index: usize| {
        format!(
            "\n    |     {} -> object with constructor '{}'",
            links[index].1, links[index].0
        )
    };
    let mut message = format!(
        "Converting circular structure to JSON\n    --> starting at object with constructor '{}'",
        links[0].0
    );
    let prefix_end = links.len().min(3);
    for index in 1..prefix_end {
        message.push_str(&link(index));
    }
    if links.len() > prefix_end + 1 {
        message.push_str("\n    |     ...");
    }
    for index in prefix_end.max(links.len().saturating_sub(1))..links.len() {
        message.push_str(&link(index));
    }
    message.push_str(&format!("\n    --- {closing_key} closes the circle"));
    message
}

fn describe_circle(circle: &[(usize, *const Value)], _again: &Value) -> String {
    let ctor = |value: &Value| match value {
        Value::Array(_) => "Array".to_string(),
        Value::Object(fields) => shared_object_ref(fields)
            .get(b"__thaw_class__".as_slice())
            .and_then(|v| v.as_str())
            .map_or_else(
                || "Object".to_string(),
                |name| plain_class_name(name).to_string(),
            ),
        _ => "Object".to_string(),
    };
    // The key under which `holder` reaches the object identified by `target`.
    let key_of = |holder: &Value, target: usize| -> String {
        let hit = |child: &Value| object_identity_key(child) == Some(target);
        match holder {
            Value::Array(items) => shared_array_ref(items)
                .iter()
                .position(|child| hit(child))
                .map_or_else(String::new, |index| format!("index {index}")),
            Value::Object(fields) => shared_object_ref(fields)
                .iter()
                .find(|(_, child)| hit(child))
                .map_or_else(String::new, |(key, _)| {
                    format!("property '{}'", String::from_utf8_lossy(key))
                }),
            _ => String::new(),
        }
    };
    // SAFETY: every pointer on the ancestor stack names a value still borrowed by an
    // enclosing serializer frame.
    let at = |index: usize| unsafe { &*circle[index].1 };
    let links: Vec<(String, String)> = (0..circle.len())
        .map(|index| {
            let key = if index == 0 {
                String::new()
            } else {
                key_of(at(index - 1), circle[index].0)
            };
            (ctor(at(index)), key)
        })
        .collect();
    circle_message(&links, &key_of(at(circle.len() - 1), circle[0].0))
}

/// The same message for a graph owned by the JS host, found by walking it through the host
/// operations (the host's own `JSON.stringify` reports only that a cycle exists).
fn host_circle_message(root: &Rc<HostLease>) -> Option<String> {
    struct Walk {
        path: Vec<(u64, String, String)>,
        done: HashSet<u64>,
        found: Option<String>,
    }
    fn visit(walk: &mut Walk, lease: &Rc<HostLease>, key: String) {
        if walk.found.is_some() || walk.done.contains(&lease.handle) {
            return;
        }
        if let Some(start) = walk.path.iter().position(|entry| entry.0 == lease.handle) {
            let links: Vec<(String, String)> = walk.path[start..]
                .iter()
                .enumerate()
                .map(|(index, (_, ctor, key))| {
                    (
                        ctor.clone(),
                        if index == 0 {
                            String::new()
                        } else {
                            key.clone()
                        },
                    )
                })
                .collect();
            walk.found = Some(circle_message(&links, &key));
            return;
        }
        if host_query(lease, 0).as_deref() != Some("object") {
            return;
        }
        let array = host_query(lease, 4).as_deref() == Some("1");
        let ctor = if array {
            "Array".to_string()
        } else {
            host_query(lease, 23)
                .filter(|name| !name.is_empty())
                .unwrap_or_else(|| "Object".to_string())
        };
        walk.path.push((lease.handle, ctor, key));
        let children: Vec<(String, Value)> = if array {
            host_enumerate_values(lease, 3)
                .into_iter()
                .enumerate()
                .map(|(index, value)| (format!("index {index}"), value.into_value()))
                .collect()
        } else {
            host_enumerable_entries(lease)
                .into_iter()
                .map(|(name, value)| {
                    (
                        format!("property '{}'", String::from_utf8_lossy(&name)),
                        value,
                    )
                })
                .collect()
        };
        for (child_key, child) in children {
            if let Value::Host(child) = &child {
                visit(walk, child, child_key);
            }
        }
        walk.path.pop();
        walk.done.insert(lease.handle);
    }
    let mut walk = Walk {
        path: Vec::new(),
        done: HashSet::new(),
        found: None,
    };
    visit(&mut walk, root, String::new());
    walk.found
}

fn plain_class_name(name: &str) -> &str {
    let plain = match name.strip_prefix("__thawmod") {
        Some(rest) => rest.split_once('_').map_or(name, |(_, plain)| plain),
        None => name,
    };
    plain.split("__thaw_").next().unwrap_or(plain)
}

fn begin_stringify() {
    STRINGIFY_ERROR.with(|error| error.set(false));
    STRINGIFY_CYCLE_MESSAGE.with(|slot| *slot.borrow_mut() = None);
}

fn stringify_cycle_message() -> String {
    STRINGIFY_CYCLE_MESSAGE
        .with(|slot| slot.borrow().clone())
        .unwrap_or_else(|| "Converting circular structure to JSON".to_string())
}

fn stringify_cycle_error() -> *const c_char {
    CString::new(format!("\u{1}TypeError\u{1}{}", stringify_cycle_message()))
        .unwrap_or_default()
        .into_raw()
}

/// The message of the cycle `JSON.stringify` just reported, for the `TypeError` the compiled
/// call throws (V8's `--> starting at object ... closes the circle` text).
#[no_mangle]
pub extern "C" fn thaw_json_stringify_error_message() -> *const c_char {
    thaw_arena::owned_string(stringify_cycle_message())
}

#[no_mangle]
pub extern "C" fn thaw_json_take_stringify_error() -> u8 {
    STRINGIFY_ERROR.with(|error| u8::from(error.replace(false)))
}

fn object_writable(object: *const Value, key: &[u8]) -> bool {
    let state_key = unsafe { thaw_json_state_key(object) };
    if unsafe { thaw_object_state(state_key, 2) } {
        return false;
    }
    (unsafe { thaw_object_state(state_key, 0) })
        || unsafe { object.as_ref() }.is_some_and(|object| json_has_own_value(object, key))
}

#[no_mangle]
pub extern "C" fn thaw_json_take_assign_error() -> u8 {
    ASSIGN_ERROR.with(|error| u8::from(error.replace(false)))
}

#[no_mangle]
pub extern "C" fn thaw_json_take_prototype_error() -> u8 {
    PROTOTYPE_ERROR.with(|error| u8::from(error.replace(false)))
}

#[no_mangle]
pub extern "C" fn thaw_json_take_from_entries_error() -> u8 {
    FROM_ENTRIES_ERROR.with(|error| u8::from(error.replace(false)))
}

#[no_mangle]
pub extern "C" fn thaw_json_take_parse_error() -> u8 {
    PARSE_ERROR.with(|error| u8::from(error.replace(false)))
}

fn array_has_index(items: &SharedArray, index: usize) -> bool {
    index < shared_array_ref(items).len()
        && !ARRAY_HOLES.with(|holes| {
            holes
                .borrow()
                .get(&(Rc::as_ptr(items) as usize))
                .is_some_and(|missing| missing.contains(&index))
        })
}

fn mark_array_holes(items: &SharedArray, indices: impl IntoIterator<Item = usize>) {
    ARRAY_HOLES.with(|holes| {
        holes
            .borrow_mut()
            .entry(Rc::as_ptr(items) as usize)
            .or_default()
            .extend(indices);
    });
}

fn install_array_holes(items: &SharedArray, holes: HashSet<usize>) {
    ARRAY_HOLES.with(|entries| {
        let previous = entries
            .borrow_mut()
            .insert(Rc::as_ptr(items) as usize, holes);
        debug_assert!(
            previous.is_none(),
            "fresh clone array already has hole metadata"
        );
    });
}

fn mark_array_present(items: &SharedArray, index: usize) {
    ARRAY_HOLES.with(|holes| {
        if let Some(missing) = holes.borrow_mut().get_mut(&(Rc::as_ptr(items) as usize)) {
            missing.remove(&index);
        }
    });
}

/// True when `value` is a live Host wrapper of a native owner (a projection that must receive
/// descriptor operations itself instead of a detached copy).
#[no_mangle]
pub unsafe extern "C" fn thaw_native_wrapper_is_live(value: *const Value) -> bool {
    let Some(Value::Host(lease)) = (unsafe { value.as_ref() }) else {
        return false;
    };
    host_query(lease, 21)
        .is_some_and(|text| usize::from_str_radix(text.trim(), 16).is_ok_and(|owner| owner != 0))
}

/// Shared identity for Object.freeze/seal/preventExtensions. Drop removes
/// runtime state before the Rc allocation can be reused.
#[no_mangle]
pub unsafe extern "C" fn thaw_json_state_key(value: *const Value) -> *const u8 {
    let Some(value) = (unsafe { value.as_ref() }) else {
        return std::ptr::null();
    };
    // A live wrapper of a native owner shares the owner's pointer-keyed integrity state.
    if let Value::Host(lease) = value {
        if let Some(owner) = host_query(lease, 21)
            .and_then(|text| usize::from_str_radix(text.trim(), 16).ok())
            .filter(|owner| *owner != 0)
        {
            return owner as *const u8;
        }
    }
    let Some(identity) = object_identity_key(value) else {
        return value as *const Value as *const u8;
    };
    identity as *const u8
}

/// The stable identity key for `object`'s own shared container (see
/// `PROTOTYPES`'s own doc comment) -- `None` for a scalar, which has no
/// shared identity to key on at all (matches the existing behavior:
/// `Object.getPrototypeOf`/`setPrototypeOf` on a primitive is a rare,
/// low-value case this compiler doesn't specially guard against
/// elsewhere either).
/// Short-hand for reading through a shared container's `UnsafeCell` --
/// used at every match arm that already destructured a `Value::Array`/
/// `Value::Object` down to its own `&SharedArray`/`&SharedObject` (so
/// `Value::as_array`/`as_object`, which need the whole `&Value`, don't
/// apply). See `SharedArray`'s own doc comment for why this is a raw
/// `UnsafeCell` read (not a `RefCell` borrow) in the first place.
fn shared_array_ref(items: &SharedArray) -> &Vec<Slot> {
    native_links::pull(Rc::as_ptr(items) as usize);
    unsafe { &*items.get() }
}

thread_local! {
    /// Bumped by every mutation of a Json container (and by the typed-side adoption in `native_links::pull`):
    /// `release_isolated_json_cycles` trusts an "acyclic" verdict only for the epoch it was computed in.
    static GRAPH_EPOCH: Cell<u64> = const { Cell::new(0) };
    /// Containers proved to reach no cycle, at the graph epoch of the proof. A cycle can only be made by a mutation,
    /// which moves the epoch on, so a container reusing an address within one epoch has no cycle either.
    static ACYCLIC: RefCell<(u64, PtrSet)> = RefCell::default();
}

fn bump_graph_epoch() {
    GRAPH_EPOCH.with(|epoch| epoch.set(epoch.get().wrapping_add(1)));
}

#[allow(clippy::mut_from_ref)]
fn shared_array_ref_mut(items: &SharedArray) -> native_links::ArrayMut<'_> {
    bump_graph_epoch();
    let address = Rc::as_ptr(items) as usize;
    native_links::pull(address);
    native_links::ArrayMut {
        vec: unsafe { &mut *items.get() },
        address,
    }
}

fn shared_object_ref(fields: &SharedObject) -> &Fields {
    native_links::pull(Rc::as_ptr(fields) as usize);
    unsafe { &*fields.get() }
}

#[allow(clippy::mut_from_ref)]
fn shared_object_ref_mut(fields: &SharedObject) -> native_links::ObjectMut<'_> {
    bump_graph_epoch();
    let address = Rc::as_ptr(fields) as usize;
    native_links::pull(address);
    native_links::ObjectMut {
        map: unsafe { &mut *fields.get() },
        address,
    }
}

fn object_identity_key(object: &Value) -> Option<usize> {
    match object {
        Value::Array(items) => Some(Rc::as_ptr(items) as usize),
        Value::Object(fields) => Some(Rc::as_ptr(fields) as usize),
        // Native allocations are aligned; the low-bit tag keeps canonical
        // host handle IDs disjoint from all native allocation identities.
        Value::Host(lease) => Some(((lease.handle as usize) << 1) | 1),
        _ => None,
    }
}

/// Decodes native WTF-8 bytes to a `String`, replacing each lone
/// surrogate (a 3-byte WTF-8 sequence) with a single U+FFFD -- where
/// `from_utf8_lossy` would emit one per invalid byte (3). A `String`
/// cannot hold a lone surrogate, so this is the lossy projection used
/// wherever a value must become a `serde_json::String` (the JS boundary)
/// or a Rust `&str`.
fn wtf8_to_string(bytes: &[u8]) -> String {
    match std::str::from_utf8(bytes) {
        Ok(text) => text.to_string(),
        Err(_) => {
            let mut fixed = Vec::with_capacity(bytes.len());
            let mut index = 0;
            while index < bytes.len() {
                if bytes[index] == 0xED
                    && index + 2 < bytes.len()
                    && (0xA0..=0xBF).contains(&bytes[index + 1])
                    && bytes[index + 2] & 0xC0 == 0x80
                {
                    fixed.extend_from_slice("\u{FFFD}".as_bytes());
                    index += 3;
                } else {
                    fixed.push(bytes[index]);
                    index += 1;
                }
            }
            String::from_utf8_lossy(&fixed).into_owned()
        }
    }
}

fn to_str(ptr: *const c_char) -> String {
    wtf8_to_string(unsafe { CStr::from_ptr(ptr) }.to_bytes())
}

fn to_key(ptr: *const c_char) -> Vec<u8> {
    canonical_key(unsafe { CStr::from_ptr(ptr) }.to_bytes())
}

fn canonical_key(bytes: &[u8]) -> Vec<u8> {
    // ASCII is already canonical: skip the UTF-16 round trip (the common key)
    if bytes.is_ascii() {
        return bytes.to_vec();
    }
    wtf8_encode_utf16(&wtf8_decode_utf16(bytes))
}

fn utf8_or_wtf8(bytes: Vec<u8>) -> Value {
    match String::from_utf8(bytes) {
        Ok(text) => Value::String(text.into()),
        Err(error) => Value::Wtf8(error.into_bytes()),
    }
}

/// A native string *value* being marshaled into JSON. Thaw's `HirType::Str`
/// is a bare pointer with no "undefined" representation, and a class
/// instance field declared without an initializer (`name!: string`) is left
/// null -- `console.log` already renders that as `(null)`. Marshaling must
/// therefore emit a JSON `null` for it rather than dereferencing the null
/// pointer: `CStr::from_ptr(null)` is undefined behavior, and the `strlen`
/// it runs is a hard segfault. Real trigger: a native class whose `string`
/// field has no initializer, constructed from JavaScript through a callback
/// (`new cls()` inside class-transformer's own `plainToInstance`).
fn string_value(value: *const c_char) -> Value {
    if value.is_null() {
        Value::Null
    } else {
        // Keep the raw WTF-8 bytes so a lone surrogate survives to the
        // serializer; a valid-UTF-8 string stays the common `Value::String`.
        // A framed Error carries its side-table props with it (the copy has no pointer identity).
        let value = if unsafe { *value } == 1 {
            unsafe { thaw_error_json_text(value) }
        } else {
            value
        };
        let bytes = unsafe { CStr::from_ptr(value) }.to_bytes();
        utf8_or_wtf8(bytes.to_vec())
    }
}

/// Identity pointer recorded in a Json string copy of a framed Error (`thaw_error_json_text`'s
/// `"\u0000id"` bag entry), without checking that the Error is still live.
fn error_id(bytes: &[u8]) -> Option<usize> {
    const NEEDLE: &[u8] = b"\"\\u0000id\":";
    if bytes.first() != Some(&1) {
        return None;
    }
    let at = bytes
        .windows(NEEDLE.len())
        .rposition(|window| window == NEEDLE)?
        + NEEDLE.len();
    let digits = bytes[at..]
        .iter()
        .take_while(|byte| byte.is_ascii_digit())
        .count();
    std::str::from_utf8(&bytes[at..at + digits])
        .ok()?
        .parse()
        .ok()
        .filter(|id| *id != 0)
}

/// The live framed Error a Json string value refers to: its own props, `===` identity and
/// edits all go through the Error side table keyed by this pointer.
fn error_ref_bytes(bytes: &[u8]) -> Option<*const c_char> {
    error_ptr_from_id(error_id(bytes)?)
}

/// The live framed Error at identity `id`, or `None` when it was reclaimed or is not a framed Error.
fn error_ptr_from_id(id: usize) -> Option<*const c_char> {
    if thaw_arena::is_dead(id) {
        return None;
    }
    let pointer = id as *const c_char;
    (unsafe { *pointer } == 1).then_some(pointer)
}

fn error_ref(value: &Value) -> Option<*const c_char> {
    match value {
        Value::String(text) => error_ref_bytes(text.as_bytes()),
        _ => None,
    }
}

/// Bytes of a framed Error string with the live side-table state of the Error it refers to.
fn live_error_bytes(bytes: &[u8]) -> std::borrow::Cow<'_, [u8]> {
    match error_ref_bytes(bytes) {
        Some(error) => std::borrow::Cow::Owned(
            unsafe { CStr::from_ptr(thaw_error_with_props(error)) }
                .to_bytes()
                .to_vec(),
        ),
        None => std::borrow::Cow::Borrowed(bytes),
    }
}

/// Own property `key` of the Error a Json string refers to (`undefined` when absent).
fn error_prop_value(error: *const c_char, key: &[u8]) -> Value {
    let Ok(key) = CString::new(key) else {
        return napi_undefined_value();
    };
    let json = unsafe { thaw_error_get_prop_json(error, key.as_ptr()) };
    if !json.is_null() {
        if let Some(value) = JsonParser::new(unsafe { CStr::from_ptr(json) }.to_bytes()).parse() {
            return live_handle_prop(value);
        }
    }
    let text = |pointer: *const c_char| {
        (!pointer.is_null() && unsafe { *pointer } != 0).then(|| string_value(pointer))
    };
    match key.as_bytes() {
        b"cause" => text(unsafe { thaw_error_cause(error) }),
        b"code" => text(unsafe { thaw_error_code(error) })
            .filter(|code| code.as_str() != Some("undefined")),
        _ => None,
    }
    .unwrap_or_else(napi_undefined_value)
}

/// A stored one-key handle marker (a thaw-js object kept alive by the error) becomes its live lease again.
fn live_handle_prop(value: Value) -> Value {
    if !engine_is_thaw_js() {
        return value;
    }
    match json_handle_ref(&value) {
        Some(handle) if matches!(value, Value::Object(_)) => {
            host_value_from_borrowed_handle(handle).unwrap_or(value)
        }
        _ => value,
    }
}

/// The native Error a thaw-js Error lease stands for: its hidden `\0id` is the Error's identity.
fn native_error_for_lease(lease: &HostLease) -> Option<*const c_char> {
    if !engine_is_thaw_js() {
        return None;
    }
    let id = host_get_property(lease, b"\0id").as_f64()?;
    (id >= 1.0 && id.fract() == 0.0)
        .then(|| error_ptr_from_id(id as usize))
        .flatten()
}

/// `native_error_for_lease` for a stored cause or prop: a live lease or a one-key handle marker.
fn native_error_for_marker(value: &Value) -> Option<*const c_char> {
    if !engine_is_thaw_js() {
        return None;
    }
    if let Value::Host(lease) = value {
        return native_error_for_lease(lease);
    }
    let handle = json_handle_ref(value)?;
    let Value::Host(lease) = host_value_from_borrowed_handle(handle)? else {
        return None;
    };
    native_error_for_lease(&lease)
}

/// thaw-js only: a live host object, or its one-key handle marker (an unadopted object literal),
/// is stored as its marker text; the error takes one reference to it. `None` otherwise.
fn error_prop_handle_marker(error: *const c_char, value: &Value) -> Option<String> {
    engine_is_thaw_js()
        .then(|| json_handle_ref(value))
        .flatten()
        .and_then(|handle| {
            HOST_OPERATIONS.with(|slot| slot.get()).and_then(|ops| {
                (without_typed_decode_scope(|| (ops.retain)(handle)) != 0).then(|| {
                    retain_for_error(error, handle);
                    format!(r#"{{"__thaw_tjs_handle__":{handle}}}"#)
                })
            })
        })
}

fn set_error_prop(error: *const c_char, key: &[u8], value: &Value) {
    let Ok(key) = CString::new(key) else {
        return;
    };
    let Ok(json) =
        CString::new(error_prop_handle_marker(error, value).unwrap_or_else(|| value.to_string()))
    else {
        return;
    };
    unsafe { thaw_error_set_prop(error, key.as_ptr(), json.as_ptr()) };
}

/// The value entry of the Error side table (`__thaw_error_set_prop_value`: `err.key = value` and the
/// constructor's `cause`). Stores `value` as `thaw_json_encode_public` does, except that thaw-js keeps
/// a live handle alive for the error (`error_prop_handle_marker`).
#[no_mangle]
pub extern "C" fn thaw_error_set_prop_value(
    error: *const c_char,
    key: *const c_char,
    value: *mut Value,
) -> bool {
    // SAFETY: the caller passes a live Json value (compiled code's Json operand).
    if let Some(marker) = error_prop_handle_marker(error, unsafe { &*value }) {
        let Ok(json) = CString::new(marker) else {
            return false;
        };
        return unsafe { thaw_error_set_prop(error, key, json.as_ptr()) };
    }
    unsafe { thaw_error_set_prop(error, key, thaw_json_encode_public(value)) }
}

thread_local! {
    // thaw-js only: the host handles that framed errors' props keep alive, as (canonical error
    // pointer, handle). Released once that error is reclaimed.
    // ponytail: an overwritten prop keeps its old reference until the error is reclaimed.
    static ERROR_PROP_RETAINS: RefCell<Vec<(usize, u64)>> = const { RefCell::new(Vec::new()) };
}

fn retain_for_error(error: *const c_char, handle: u64) {
    thaw_arena::register_reset_hook(reset_error_prop_retains);
    let error = thaw_error_canonical_pointer(error.cast());
    ERROR_PROP_RETAINS.with(|retains| retains.borrow_mut().push((error, handle)));
}

/// Releases the handles of reclaimed errors. A non-tracing reset is terminal, so it releases all.
fn reset_error_prop_retains(tracing: bool) {
    let dead = ERROR_PROP_RETAINS.with(|retains| {
        let mut retains = retains.borrow_mut();
        let (dead, live): (Vec<_>, Vec<_>) = std::mem::take(&mut *retains)
            .into_iter()
            .partition(|(error, _)| !tracing || thaw_arena::was_reclaimed(*error));
        *retains = live;
        dead
    });
    for (_, handle) in dead {
        if let Some(ops) = HOST_OPERATIONS.with(|slot| slot.get()) {
            without_typed_decode_scope(|| (ops.release)(handle));
        }
    }
}

fn error_has_prop(error: *const c_char, key: &[u8]) -> bool {
    CString::new(key).is_ok_and(|key| unsafe { thaw_error_has_prop(error, key.as_ptr()) })
}

/// Two Json strings that are copies of framed Errors are the same Error exactly when they carry
/// the same identity; every other pair compares by text.
fn json_strings_same(left: &[u8], right: &[u8]) -> bool {
    match (error_id(left), error_id(right)) {
        (Some(left), Some(right)) => left == right,
        _ => left == right,
    }
}

// A Box<Value> is outside thaw-arena, but generated globals/captured arena
// cells can hold its raw pointer. Keep one arena token reachable from that
// pointer and dispose the box when the token becomes unreachable at reset.
/// Hasher for tables keyed by an address of this process's own allocations (never by program input, so no seed is
/// needed): one multiply instead of SipHash. Tables keyed by JSON keys, strings or other program input must not use it.
#[derive(Default)]
pub(crate) struct PtrHasher(u64);

impl std::hash::Hasher for PtrHasher {
    fn finish(&self) -> u64 {
        self.0 ^ (self.0 >> 29)
    }
    fn write(&mut self, bytes: &[u8]) {
        for byte in bytes {
            self.write_u64(u64::from(*byte));
        }
    }
    fn write_usize(&mut self, value: usize) {
        self.write_u64(value as u64);
    }
    fn write_u64(&mut self, value: u64) {
        self.0 = (self.0 ^ value).wrapping_mul(0x9E37_79B9_7F4A_7C15);
    }
}

pub(crate) type PtrMap<V> = HashMap<usize, V, std::hash::BuildHasherDefault<PtrHasher>>;
type PtrSet = HashSet<usize, std::hash::BuildHasherDefault<PtrHasher>>;

thread_local! {
    // The serial distinguishes an old dead root from a new Box reusing its
    // address while a Host release callback reenters this thread.
    static NEXT_ARENA_OWNED_JSON_ROOT: Cell<u64> = const { Cell::new(0) };
    // Element cells handed out without a handle of their own. The table holds one reference, so a write copies the
    // cell and cycle severing keeps it; the arena reset drops it once nothing points at the address.
    static LENT_CELLS: RefCell<PtrMap<Rc<Value>>> = RefCell::new(PtrMap::default());
    static ARENA_OWNED_JSON_ROOTS: RefCell<PtrMap<(usize, bool, u64, u32)>> = RefCell::new(PtrMap::default());
    // Boxes not yet in `ARENA_OWNED_JSON_ROOTS`: most are destroyed by generated code soon after they are made, and
    // registering one costs an arena token and two tables. They are registered when this list fills, before the
    // table is read, and before an arena reset.
    static WAITING_JSON_ROOTS: RefCell<Vec<usize>> = const { RefCell::new(Vec::new()) };
    static JSON_ROOT_PINS: RefCell<PtrMap<(usize, bool)>> = RefCell::new(PtrMap::default());
    static JSON_ROOT_LEASES: RefCell<HashMap<u64, JsonRootLease>> = RefCell::new(HashMap::new());
    static NEXT_JSON_ROOT_LEASE: Cell<u64> = const { Cell::new(0) };
    static JSON_BINDING_OWNERS: RefCell<HashMap<JsonBindingOwnerKey, JsonBindingOwnerEntry>> =
        RefCell::new(HashMap::new());
    static JSON_GLOBAL_BINDINGS: RefCell<HashMap<u64, usize>> = RefCell::new(HashMap::new());
    static JSON_GLOBAL_BINDING_IDS: RefCell<PtrMap<u64>> = RefCell::new(PtrMap::default());
    static JSON_GLOBAL_CLEANUP_ACTIVE: Cell<bool> = const { Cell::new(false) };
}

static NEXT_JSON_GLOBAL_BINDING: AtomicU64 = AtomicU64::new(1);

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
enum JsonBindingOwnerKey {
    Arena(thaw_arena::AllocationId, usize),
    Global(u64),
}

#[derive(Clone, Copy)]
struct JsonBindingOwnerEntry {
    value: usize,
    root_serial: u64,
    edge_owner: usize,
}

#[repr(C)]
pub struct JsonBindingStoreResult {
    pub value: *mut Value,
    pub result_lease: u64,
    pub error: *const c_char,
}

struct JsonRootLease {
    value: usize,
    _token_root: thaw_arena::ArenaRoot,
}

impl Drop for JsonRootLease {
    fn drop(&mut self) {
        // A lease held by another thread-local (a thrown exception packet) can drop during
        // thread teardown, after `JSON_ROOT_PINS` is gone; touching it then aborts the process
        // at exit. The pins die with the thread, so there is nothing left to release.
        let Ok(destroy) = JSON_ROOT_PINS.try_with(|pins| {
            let mut pins = pins.borrow_mut();
            let Some((count, requested)) = pins.get_mut(&self.value) else {
                return false;
            };
            *count -= 1;
            if *count == 0 {
                let requested = *requested;
                pins.remove(&self.value);
                requested
            } else {
                false
            }
        }) else {
            return;
        };
        if destroy {
            unsafe { thaw_json_destroy(self.value as *mut Value) };
        }
    }
}

/// Keeps a tracked Box<Value> alive independently of tracing arena resets.
fn exception_json_root_lease(value: *const Value) -> Option<Box<dyn std::any::Any>> {
    let key = value as usize;
    let token = arena_owned_roots(|roots| roots.borrow().get(&key).map(|entry| entry.0))?;
    JSON_ROOT_PINS.with(|pins| {
        let mut pins = pins.borrow_mut();
        let entry = pins.entry(key).or_insert((0, false));
        entry.0 = entry.0.checked_add(1)?;
        Some(Box::new(JsonRootLease {
            value: key,
            _token_root: thaw_arena::ArenaRoot::new(token),
        }) as Box<dyn std::any::Any>)
    })
}

fn acquire_json_root_lease(value: *const Value) -> Option<JsonRootLease> {
    let key = value as usize;
    let token = arena_owned_roots(|roots| roots.borrow().get(&key).map(|entry| entry.0))?;
    JSON_ROOT_PINS.with(|pins| {
        let mut pins = pins.borrow_mut();
        let entry = pins.entry(key).or_insert((0, false));
        entry.0 = entry.0.checked_add(1)?;
        Some(JsonRootLease {
            value: key,
            _token_root: thaw_arena::ArenaRoot::new(token),
        })
    })
}

fn publish_json_root_lease(lease: JsonRootLease) -> Option<u64> {
    JSON_ROOT_LEASES.with(|leases| {
        let mut leases = leases.try_borrow_mut().ok()?;
        leases.try_reserve(1).ok()?;
        let id = NEXT_JSON_ROOT_LEASE.with(|next| {
            let id = next.get().checked_add(1)?;
            next.set(id);
            Some(id)
        })?;
        leases.insert(id, lease);
        Some(id)
    })
}

/// How many boxes may wait for registration.
const WAITING_JSON_ROOT_LIMIT: usize = 8;

fn wait_as_json_root(value: *mut Value) {
    let oldest = WAITING_JSON_ROOTS.with(|waiting| {
        let mut waiting = waiting.borrow_mut();
        if waiting.capacity() == 0 {
            thaw_arena::register_pre_reset_hook(register_waiting_json_roots);
        }
        let oldest = (waiting.len() == WAITING_JSON_ROOT_LIMIT).then(|| waiting.remove(0));
        waiting.push(value as usize);
        oldest
    });
    if let Some(oldest) = oldest {
        register_json_root(oldest as *mut Value);
    }
}

/// Removes `value` from the waiting boxes; false when it was not one.
fn take_waiting_json_root(value: *mut Value) -> bool {
    WAITING_JSON_ROOTS.with(|waiting| {
        let mut waiting = waiting.borrow_mut();
        match waiting.iter().rposition(|&found| found == value as usize) {
            Some(at) => {
                waiting.remove(at);
                true
            }
            None => false,
        }
    })
}

fn register_waiting_json_roots() {
    while let Some(oldest) = WAITING_JSON_ROOTS.with(|waiting| waiting.borrow().first().copied()) {
        register_json_root(oldest as *mut Value);
    }
}

/// `ARENA_OWNED_JSON_ROOTS`, with every box in it.
fn arena_owned_roots<R>(read: impl FnOnce(&RefCell<PtrMap<(usize, bool, u64, u32)>>) -> R) -> R {
    register_waiting_json_roots();
    ARENA_OWNED_JSON_ROOTS.with(read)
}

fn untrack_arena_owned_json_root(value: *mut Value) {
    if take_waiting_json_root(value) {
        return;
    }
    let removed = ARENA_OWNED_JSON_ROOTS.with(|roots| {
        let mut roots = roots.borrow_mut();
        match roots.get_mut(&(value as usize)) {
            Some(entry) if entry.3 > 1 => {
                entry.3 -= 1;
                false
            }
            Some(_) => roots.remove(&(value as usize)).is_some(),
            None => false,
        }
    });
    if removed {
        thaw_arena::forget_references(value as usize);
    }
}

/// Consume a JSON Box while preserving its address if an exception packet
/// still publishes that pointer. The packet's native slot remains valid and
/// observes the consumed value as null until its lease is released.
unsafe fn consume_owned_json_value(value: *mut Value) -> Value {
    if is_lent(value) {
        return unsafe { (*value).clone() };
    }
    untrack_typed_decode_child(value);
    untrack_arena_owned_json_root(value);
    Rc::unwrap_or_clone(unsafe { Rc::from_raw(value) })
}

fn exception_json_root_is_pinned(value: *const Value) -> bool {
    JSON_ROOT_PINS.with(|pins| {
        pins.borrow()
            .get(&(value as usize))
            .is_some_and(|(count, _)| *count != 0)
    })
}

/// Pins a tracked Json root as a temporary borrowed dependency. Interior
/// pointers pass their owning parent root and keep that lease for the same
/// expression lifetime.
#[no_mangle]
pub extern "C" fn thaw_json_root_pin(value: *const Value) -> u64 {
    let Some(lease) = acquire_json_root_lease(value) else {
        return 0;
    };
    publish_json_root_lease(lease).unwrap_or_default()
}

/// Releases a temporary borrowed-root pin returned by `thaw_json_root_pin`.
#[no_mangle]
pub extern "C" fn thaw_json_root_unpin(lease_id: u64) -> u8 {
    let lease = JSON_ROOT_LEASES.with(|leases| leases.borrow_mut().remove(&lease_id));
    u8::from(lease.is_some())
}

fn reset_arena_owned_json_roots(tracing: bool) {
    native_links::reset(tracing);
    if !tracing {
        // A non-tracing reset is the terminal cleanup boundary. Retire global
        // owners first so their registered slots are cleared/unregistered
        // before any remaining Box roots are destroyed.
        let global_ids = JSON_GLOBAL_BINDINGS
            .with(|bindings| bindings.borrow().keys().copied().collect::<Vec<_>>());
        JSON_GLOBAL_CLEANUP_ACTIVE.with(|active| active.set(true));
        for id in global_ids {
            unsafe { thaw_json_release_global_binding(id) };
        }
        JSON_GLOBAL_CLEANUP_ACTIVE.with(|active| active.set(false));
    }
    let dead = ARENA_OWNED_JSON_ROOTS.with(|roots| {
        roots
            .borrow()
            .iter()
            .filter_map(|(&value, &(token, was_traced, serial, _))| {
                let reclaimed = !tracing || !was_traced || thaw_arena::was_reclaimed(token);
                if !reclaimed {
                    return None;
                }
                JSON_ROOT_PINS.with(|pins| {
                    let mut pins = pins.borrow_mut();
                    if let Some((count, requested)) = pins.get_mut(&value) {
                        if *count != 0 {
                            *requested = true;
                            return None;
                        }
                    }
                    Some((value, serial))
                })
            })
            .collect::<Vec<_>>()
    });
    for (value, serial) in dead {
        // A previous release callback can destroy this root and even create
        // a new Box at the same address. Remove only the exact old owner,
        // and drop it with no side-table borrow held across reentry.
        let removed = ARENA_OWNED_JSON_ROOTS.with(|roots| {
            let mut roots = roots.borrow_mut();
            if roots.get(&value).is_some_and(|entry| entry.2 == serial) {
                roots.remove(&value)
            } else {
                None
            }
        });
        let Some((_, _, _, handles)) = removed else {
            continue;
        };
        thaw_arena::forget_references(value);
        // a lent cell has no handles: only the table's reference ends
        if let Some(cell) = unlend(value) {
            unsafe { thaw_json_destroy(Rc::into_raw(cell).cast_mut()) };
            continue;
        }
        // one reference to the cell for each handle
        for _ in 0..handles {
            unsafe { thaw_json_destroy(value as *mut Value) };
        }
    }
}

/// Tie an owned Json box to the existing arena reachability graph.
/// Returning or capturing its pointer preserves the token; an unescaped
/// temporary is released when the invocation arena resets.
#[no_mangle]
pub extern "C" fn thaw_json_track_arena_owned_root(value: *mut Value) -> *mut Value {
    // before the first registration there is no reset to register for, so that one is done at once
    if value.is_null() || !thaw_arena::reclaim_armed() {
        return register_json_root(value);
    }
    let known = WAITING_JSON_ROOTS.with(|waiting| waiting.borrow().contains(&(value as usize)))
        || ARENA_OWNED_JSON_ROOTS.with(|roots| roots.borrow().contains_key(&(value as usize)));
    if !known {
        wait_as_json_root(value);
    }
    value
}

fn register_json_root(value: *mut Value) -> *mut Value {
    if value.is_null() {
        return value;
    }
    let was_waiting = take_waiting_json_root(value);
    let known = ARENA_OWNED_JSON_ROOTS.with(|roots| {
        let mut roots = roots.borrow_mut();
        let entry = roots.get_mut(&(value as usize));
        let known = entry.is_some();
        // a second handle on the same cell (one that was still waiting): the reset has to end it too
        if let Some(entry) = entry.filter(|_| was_waiting) {
            entry.3 += 1;
        }
        known
    });
    if known {
        return value;
    }
    let traced = thaw_arena::is_tracing();
    let token = thaw_arena::thaw_arena_alloc(1, 1);
    if token.is_null() {
        set_host_error("Unable to retain JSON value".into());
        unsafe { thaw_json_destroy(value) };
        return std::ptr::null_mut();
    }
    thaw_arena::register_reset_hook(reset_arena_owned_json_roots);
    thaw_arena::register_trace_hook(trace_json_error_refs);
    let serial = NEXT_ARENA_OWNED_JSON_ROOT.with(|next| {
        let serial = next.get().checked_add(1);
        if let Some(serial) = serial {
            next.set(serial);
        }
        serial
    });
    let Some(serial) = serial else {
        set_host_error("Unable to retain JSON value".into());
        unsafe { thaw_json_destroy(value) };
        return std::ptr::null_mut();
    };
    ARENA_OWNED_JSON_ROOTS.with(|roots| {
        roots
            .borrow_mut()
            .insert(value as usize, (token as usize, traced, serial, 1));
    });
    if traced {
        thaw_arena::replace_reference(value as usize, 0, token as usize);
    }
    value
}

/// A live Json box keeps alive the Errors its strings refer to (see `error_id`).
fn trace_json_error_refs(owner: usize, pending: &mut Vec<usize>) {
    if !thaw_arena::error_ids_taken()
        || !arena_owned_roots(|roots| roots.borrow().contains_key(&owner))
    {
        return;
    }
    let mut seen = std::collections::HashSet::new();
    // SAFETY: a tracked root is a live Box, and nothing mutates Json values during a reset.
    let mut work = vec![unsafe { &*(owner as *const Value) }];
    while let Some(value) = work.pop() {
        match value {
            Value::String(text) if text.as_bytes().first() == Some(&1) => {
                thaw_arena::push_error_ids(text.as_bytes(), pending);
            }
            Value::Array(items) if seen.insert(Rc::as_ptr(items) as usize) => {
                work.extend(unsafe { &*items.get() }.iter().map(|slot| &**slot));
            }
            Value::Object(fields) if seen.insert(Rc::as_ptr(fields) as usize) => {
                work.extend(unsafe { &*fields.get() }.values().map(|slot| &**slot));
            }
            _ => {}
        }
    }
}

fn register_json_binding_owner_reset() {
    thaw_arena::register_metadata_reset_hook(reset_json_binding_owners);
}

fn reset_json_binding_owners(tracing: bool) {
    JSON_BINDING_OWNERS.with(|owners| {
        let mut owners = owners.borrow_mut();
        let dead = owners
            .iter()
            .filter_map(|(key, entry)| match key {
                JsonBindingOwnerKey::Arena(id, _)
                    if !tracing || thaw_arena::allocation_identity(id.base) != Some(*id) =>
                {
                    Some((*key, entry.edge_owner, entry.value))
                }
                _ => None,
            })
            .collect::<Vec<_>>();
        for (key, edge_owner, value) in dead {
            if let JsonBindingOwnerKey::Arena(id, _) = key {
                // The arena edge key carries this exact allocation generation,
                // so pruning cannot remove current edges at a reused address.
                thaw_arena::remove_allocation_reference(id, edge_owner, value);
            }
            owners.remove(&key);
        }
    });
}

fn json_arena_binding_owner_key(
    owner: *mut u8,
    slot: *mut *mut Value,
) -> Result<(JsonBindingOwnerKey, usize), String> {
    if owner.is_null() || slot.is_null() {
        return Err("Invalid Json binding owner".into());
    }
    let slot_address = slot as usize;
    let Some(id) = thaw_arena::allocation_identity(owner as usize) else {
        return Err("Json binding owner is not a live arena allocation".into());
    };
    let Some((slot_id, offset)) = thaw_arena::allocation_span_identity(
        slot_address,
        std::mem::size_of::<*mut Value>(),
        std::mem::align_of::<*mut Value>(),
    ) else {
        return Err("Json binding slot does not fit an aligned owner allocation span".into());
    };
    if slot_id != id {
        return Err("Json binding slot is outside its owner allocation".into());
    }
    Ok((JsonBindingOwnerKey::Arena(id, offset), owner as usize))
}

fn retire_arena_owned_json_root(value: usize, serial: u64) {
    // Never let stale owner metadata request destruction of a new Box that
    // happens to reuse this address.
    if !arena_owned_roots(|roots| {
        roots
            .borrow()
            .get(&value)
            .is_some_and(|entry| entry.2 == serial)
    }) {
        return;
    }
    let pinned = JSON_ROOT_PINS.with(|pins| {
        let mut pins = pins.borrow_mut();
        let Some((count, requested)) = pins.get_mut(&value) else {
            return false;
        };
        if *count == 0 {
            return false;
        }
        *requested = true;
        true
    });
    if pinned {
        return;
    }
    let removed = arena_owned_roots(|roots| {
        let mut roots = roots.borrow_mut();
        if roots.get(&value).is_some_and(|entry| entry.2 == serial) {
            roots.remove(&value)
        } else {
            None
        }
    });
    if removed.is_some() {
        thaw_arena::forget_references(value);
        unsafe { thaw_json_destroy(value as *mut Value) };
    }
}

/// Store one owned Json root in a shared binding cell. `mode` is 0 for a
/// borrowed source (which is shallow-shared) and 1 for a fresh Box whose
/// ownership transfers to this call, including on failure.
///
/// `owner` is the captured cell address or owning frame allocation. A global
/// slot passes its own address for both `owner` and `slot`.
unsafe fn store_json_binding(
    key: JsonBindingOwnerKey,
    slot: *mut *mut Value,
    edge_owner: usize,
    source: *mut Value,
    mode: u8,
) -> JsonBindingStoreResult {
    let consume_source = |source: *mut Value| {
        if mode == 1 && !source.is_null() {
            unsafe { thaw_json_destroy(source) };
        }
    };
    let failure = |message: &str, source: *mut Value| {
        set_host_error(message.to_string());
        consume_source(source);
        JsonBindingStoreResult {
            value: std::ptr::null_mut(),
            result_lease: 0,
            error: thaw_json_take_host_error(),
        }
    };
    if source.is_null() || mode > 1 {
        return failure("Invalid Json binding source", source);
    }
    let reserved = JSON_BINDING_OWNERS.with(|owners| {
        let Ok(mut owners) = owners.try_borrow_mut() else {
            return false;
        };
        owners.contains_key(&key) || owners.try_reserve(1).is_ok()
    }) && JSON_ROOT_LEASES.with(|leases| {
        leases
            .try_borrow_mut()
            .is_ok_and(|mut leases| leases.try_reserve(1).is_ok())
    });
    if !reserved {
        return failure("Unable to reserve Json binding owner", source);
    }
    register_json_binding_owner_reset();

    let stored = if mode == 0 {
        unsafe { thaw_json_share(source) }
    } else {
        source
    };
    if stored.is_null() {
        return failure("Unable to share Json binding value", source);
    }
    let tracked = thaw_json_track_arena_owned_root(stored);
    if tracked.is_null() {
        return JsonBindingStoreResult {
            value: std::ptr::null_mut(),
            result_lease: 0,
            error: thaw_json_take_host_error(),
        };
    }
    let Some(root_serial) =
        arena_owned_roots(|roots| roots.borrow().get(&(tracked as usize)).map(|entry| entry.2))
    else {
        set_host_error("Json binding root was not tracked".into());
        unsafe { thaw_json_destroy(tracked) };
        return JsonBindingStoreResult {
            value: std::ptr::null_mut(),
            result_lease: 0,
            error: thaw_json_take_host_error(),
        };
    };
    let Some(result_pin) = acquire_json_root_lease(tracked) else {
        set_host_error("Unable to pin Json binding result".into());
        retire_arena_owned_json_root(tracked as usize, root_serial);
        return JsonBindingStoreResult {
            value: std::ptr::null_mut(),
            result_lease: 0,
            error: thaw_json_take_host_error(),
        };
    };
    let Some(result_lease) = publish_json_root_lease(result_pin) else {
        set_host_error("Unable to publish Json binding result lease".into());
        retire_arena_owned_json_root(tracked as usize, root_serial);
        return JsonBindingStoreResult {
            value: std::ptr::null_mut(),
            result_lease: 0,
            error: thaw_json_take_host_error(),
        };
    };

    let previous = JSON_BINDING_OWNERS.with(|owners| {
        let mut owners = owners.borrow_mut();
        let previous = owners.insert(
            key,
            JsonBindingOwnerEntry {
                value: tracked as usize,
                root_serial,
                edge_owner,
            },
        );
        unsafe {
            slot.write(tracked);
        }
        let previous_value = previous.map_or(0, |entry| entry.value);
        match key {
            JsonBindingOwnerKey::Arena(id, _) => {
                thaw_arena::replace_allocation_reference(
                    id,
                    edge_owner,
                    previous_value,
                    tracked as usize,
                );
            }
            JsonBindingOwnerKey::Global(_) => {
                thaw_arena::replace_reference(edge_owner, previous_value, tracked as usize);
            }
        }
        previous
    });
    if let Some(previous) = previous {
        if previous.value != tracked as usize || previous.root_serial != root_serial {
            retire_arena_owned_json_root(previous.value, previous.root_serial);
        }
    }
    JsonBindingStoreResult {
        value: tracked,
        result_lease,
        error: std::ptr::null(),
    }
}

/// Registers a static Json binding slot as an explicit arena root and returns
/// its generation-safe process-local owner ID. The slot must remain valid
/// until `thaw_json_release_global_binding` succeeds.
#[no_mangle]
pub unsafe extern "C" fn thaw_json_register_global_binding(slot: *mut *mut Value) -> u64 {
    if JSON_GLOBAL_CLEANUP_ACTIVE.with(Cell::get) {
        set_host_error("Json global binding registration during terminal cleanup".into());
        return 0;
    }
    if slot.is_null() {
        set_host_error("Invalid Json global binding slot".into());
        return 0;
    }
    let address = slot as usize;
    if let Some(id) = JSON_GLOBAL_BINDING_IDS.with(|ids| ids.borrow().get(&address).copied()) {
        return id;
    }
    let reserved = JSON_GLOBAL_BINDINGS.with(|bindings| {
        bindings
            .try_borrow_mut()
            .is_ok_and(|mut bindings| bindings.try_reserve(1).is_ok())
    }) && JSON_GLOBAL_BINDING_IDS.with(|ids| {
        ids.try_borrow_mut()
            .is_ok_and(|mut ids| ids.try_reserve(1).is_ok())
    });
    if !reserved {
        set_host_error("Unable to reserve Json global binding".into());
        return 0;
    }
    // Terminal cleanup must know about a registered global even if its first
    // store never runs (for example, module initialization throws).
    register_json_binding_owner_reset();
    thaw_arena::register_reset_hook(reset_arena_owned_json_roots);
    // `AtomicU64::fetch_update` is deprecated in favour of `try_update` on
    // newer toolchains, which older supported toolchains do not have yet.
    let mut id = NEXT_JSON_GLOBAL_BINDING.load(Ordering::Relaxed);
    loop {
        let Some(next) = id.checked_add(1) else {
            set_host_error("Json global binding identity exhausted".into());
            return 0;
        };
        match NEXT_JSON_GLOBAL_BINDING.compare_exchange_weak(
            id,
            next,
            Ordering::Relaxed,
            Ordering::Relaxed,
        ) {
            Ok(_) => break,
            Err(current) => id = current,
        }
    }
    unsafe { thaw_arena::thaw_arena_register_root(slot.cast()) };
    JSON_GLOBAL_BINDINGS.with(|bindings| {
        bindings.borrow_mut().insert(id, address);
    });
    JSON_GLOBAL_BINDING_IDS.with(|ids| {
        ids.borrow_mut().insert(address, id);
    });
    id
}

/// Stores a Json value in a previously registered global binding.
#[no_mangle]
pub unsafe extern "C" fn thaw_json_store_global_binding(
    id: u64,
    source: *mut Value,
    mode: u8,
) -> JsonBindingStoreResult {
    let Some(slot_address) =
        JSON_GLOBAL_BINDINGS.with(|bindings| bindings.borrow().get(&id).copied())
    else {
        set_host_error("Json global binding is inactive".into());
        if mode == 1 && !source.is_null() {
            unsafe { thaw_json_destroy(source) };
        }
        return JsonBindingStoreResult {
            value: std::ptr::null_mut(),
            result_lease: 0,
            error: thaw_json_take_host_error(),
        };
    };
    unsafe {
        store_json_binding(
            JsonBindingOwnerKey::Global(id),
            slot_address as *mut *mut Value,
            slot_address,
            source,
            mode,
        )
    }
}

/// Retires a global Json binding before its JIT/module slot is released.
/// Returns one for an active ID and zero for an already inactive ID.
#[no_mangle]
pub unsafe extern "C" fn thaw_json_release_global_binding(id: u64) -> u8 {
    let slot_address = JSON_GLOBAL_BINDINGS.with(|bindings| bindings.borrow_mut().remove(&id));
    let Some(slot_address) = slot_address else {
        return 0;
    };
    JSON_GLOBAL_BINDING_IDS.with(|ids| {
        ids.borrow_mut().remove(&slot_address);
    });
    let slot = slot_address as *mut *mut Value;
    unsafe { slot.write(std::ptr::null_mut()) };
    let previous = JSON_BINDING_OWNERS
        .with(|owners| owners.borrow_mut().remove(&JsonBindingOwnerKey::Global(id)));
    if let Some(previous) = previous {
        if previous.value != 0 {
            thaw_arena::replace_reference(previous.edge_owner, previous.value, 0);
        }
    }
    unsafe { thaw_arena::thaw_arena_unregister_root(slot.cast()) };
    if let Some(previous) = previous {
        if previous.value != 0 {
            retire_arena_owned_json_root(previous.value, previous.root_serial);
        }
    }
    1
}

/// Stores a Json value in a shared arena binding cell.
#[no_mangle]
pub unsafe extern "C" fn thaw_json_store_arena_binding(
    owner: *mut u8,
    slot: *mut *mut Value,
    source: *mut Value,
    mode: u8,
) -> JsonBindingStoreResult {
    let (key, edge_owner) = match json_arena_binding_owner_key(owner, slot) {
        Ok(owner) => owner,
        Err(error) => {
            set_host_error(error);
            if mode == 1 && !source.is_null() {
                unsafe { thaw_json_destroy(source) };
            }
            return JsonBindingStoreResult {
                value: std::ptr::null_mut(),
                result_lease: 0,
                error: thaw_json_take_host_error(),
            };
        }
    };
    unsafe { store_json_binding(key, slot, edge_owner, source, mode) }
}

/// Exposes the arena token which keeps a tracked Box<Value> alive so runtime
/// exception carriers can pin the same reachability node.
pub fn arena_owned_json_root_token(value: *const Value) -> Option<usize> {
    if value.is_null() {
        return None;
    }
    arena_owned_roots(|roots| roots.borrow().get(&(value as usize)).map(|entry| entry.0))
}

thread_local! {
    static JSON_BOXES_CREATED: Cell<u64> = const { Cell::new(0) };
    static JSON_BOXES_DESTROYED: Cell<u64> = const { Cell::new(0) };
    static JSON_STATS_REGISTERED: Cell<bool> = const { Cell::new(false) };
    // THAW_ARENA_STATS only: live box address -> creating call site (`leak`'s caller).
}
// A static (not thread-local) so the exit-time stats provider still sees it after TLS teardown.
static JSON_BOX_SITES: Mutex<Option<HashMap<usize, &'static std::panic::Location<'static>>>> =
    Mutex::new(None);

fn json_box_stats(sink: &mut thaw_arena::StatsSink) {
    let get = |c: &'static std::thread::LocalKey<Cell<u64>>| c.try_with(Cell::get).unwrap_or(0);
    let len = |n: Option<usize>| n.unwrap_or(0) as u64;
    let mut by_site: HashMap<String, u64> = HashMap::new();
    if let Some(sites) = JSON_BOX_SITES
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .as_ref()
    {
        for site in sites.values() {
            *by_site
                .entry(format!("{}:{}", site.file(), site.line()))
                .or_default() += 1;
        }
    }
    let mut by_site: Vec<_> = by_site.into_iter().collect();
    by_site.sort_by_key(|(_, n)| std::cmp::Reverse(*n));
    for (site, n) in by_site.into_iter().take(8) {
        sink.add("json_outstanding", &site, n);
    }
    sink.add("json", "created", get(&JSON_BOXES_CREATED));
    sink.add("json", "destroyed", get(&JSON_BOXES_DESTROYED));
    sink.add(
        "json",
        "arena_owned",
        len(ARENA_OWNED_JSON_ROOTS.try_with(|r| r.borrow().len()).ok()),
    );
    sink.add(
        "json",
        "root_pins",
        len(JSON_ROOT_PINS.try_with(|r| r.borrow().len()).ok()),
    );
}

/// Produces a Json Box handed to generated code. Counted for THAW_ARENA_STATS attribution.
#[track_caller]
fn leak(value: Value) -> *mut Value {
    JSON_BOXES_CREATED.with(|c| c.set(c.get() + 1));
    if thaw_arena::stats_enabled() && !JSON_STATS_REGISTERED.with(|r| r.replace(true)) {
        thaw_arena::register_stats_provider(json_box_stats);
    }
    adopt(Rc::new(value))
}

/// A new handle on `cell`, to be ended by one `thaw_json_destroy` (or by an arena reset).
#[track_caller]
fn adopt(cell: Rc<Value>) -> *mut Value {
    let raw = Rc::into_raw(cell).cast_mut();
    if thaw_arena::stats_enabled() {
        let site = std::panic::Location::caller();
        let mut sites = JSON_BOX_SITES.lock().unwrap_or_else(|e| e.into_inner());
        sites
            .get_or_insert_with(HashMap::new)
            .insert(raw as usize, site);
    }
    // Stage 2: every Box handed to generated code is owned by an arena token once resets run,
    // so a Box the compiler could not prove fresh is still freed with its last reference.
    if thaw_arena::reclaim_armed() {
        wait_as_json_root(raw);
    }
    raw
}

/// Records `prototype` as `object`'s prototype (`Object.create(proto)`,
/// `Object.setPrototypeOf(object, prototype)`). Returns `object` back
/// unchanged, so a caller can use this as one leg of a single expression
/// (`Object.setPrototypeOf` itself returns its first argument) instead of
/// needing a separate void-call statement. See `PROTOTYPES`'s own doc
/// comment for what this does and doesn't model.
///
/// # Safety
/// `object` must be null or point to a valid, mutable JSON `Value`;
/// `prototype` must be null or point to a valid JSON `Value` that
/// outlives this call.
#[no_mangle]
pub unsafe extern "C" fn thaw_json_set_prototype(
    object: *mut Value,
    prototype: *mut Value,
) -> *mut Value {
    PROTOTYPE_ERROR.with(|error| error.set(false));
    if object.is_null() {
        PROTOTYPE_ERROR.with(|error| error.set(true));
        return object;
    }
    let Some(key) = object_identity_key(unsafe { &*object }) else {
        PROTOTYPE_ERROR.with(|error| error.set(true));
        return object;
    };
    let valid_prototype = match unsafe { prototype.as_ref() } {
        Some(Value::Null | Value::Array(_) | Value::Host(_)) => true,
        Some(value @ Value::Object(_)) => {
            !is_napi_undefined(value) && non_finite_number(value).is_none()
        }
        _ => false,
    };
    if !valid_prototype {
        PROTOTYPE_ERROR.with(|error| error.set(true));
        return object;
    }
    let previous = PROTOTYPES.with(|table| table.borrow().get(&key).cloned());
    let previous_key = previous.as_ref().and_then(object_identity_key);
    let new_key = unsafe { prototype.as_ref() }.and_then(object_identity_key);
    if !unsafe { thaw_object_state(thaw_json_state_key(object), 0) } && previous_key != new_key {
        PROTOTYPE_ERROR.with(|error| error.set(true));
        return object;
    }
    let mut current = unsafe { &*prototype }.clone();
    let mut seen = HashSet::new();
    while let Some(identity) = object_identity_key(&current) {
        if identity == key || !seen.insert(identity) {
            PROTOTYPE_ERROR.with(|error| error.set(true));
            return object;
        }
        let Some(next) = PROTOTYPES.with(|table| table.borrow().get(&identity).cloned()) else {
            break;
        };
        current = next;
    }
    PROTOTYPES.with(|table| {
        let previous = {
            table
                .borrow_mut()
                .insert(key, unsafe { &*prototype }.clone())
        };
        drop(previous);
    });
    object
}

/// Returns the prototype `thaw_json_set_prototype` recorded for `object`,
/// or a fresh JSON `null` if none was ever recorded (`Object.create(null)`,
/// or a plain object literal that was never passed through
/// `Object.create`/`Object.setPrototypeOf`).
#[no_mangle]
pub extern "C" fn thaw_json_get_prototype(object: *const Value) -> *mut Value {
    if let Some(Value::Host(lease)) = unsafe { object.as_ref() } {
        return leak(
            host_enumerate_values(lease, 8)
                .into_iter()
                .next()
                .map(Slot::into_value)
                .unwrap_or(Value::Null),
        );
    }
    let Some(key) = (unsafe { object.as_ref() }).and_then(object_identity_key) else {
        return leak(Value::Null);
    };
    leak(
        PROTOTYPES
            .with(|table| table.borrow().get(&key).cloned())
            .unwrap_or(Value::Null),
    )
}

/// 1 when `object` is a native array/object whose prototype was never recorded (it has the realm's
/// default `Array.prototype`/`Object.prototype`), else 0 (a recorded prototype, `Object.create(null)`, a scalar).
#[no_mangle]
pub extern "C" fn thaw_json_prototype_unrecorded(object: *const Value) -> u64 {
    let Some(value @ (Value::Array(_) | Value::Object(_))) = (unsafe { object.as_ref() }) else {
        return 0;
    };
    let recorded = object_identity_key(value)
        .is_some_and(|key| PROTOTYPES.with(|table| table.borrow().contains_key(&key)));
    u64::from(!recorded)
}

/// Gives a borrowed Json value (e.g. the arena-owned result of a caught
/// exception projection) a new owned handle that shares its containers
/// (`Value::clone` is `Rc::clone` for arrays/objects), so the caller can
/// destroy or arena-root the result without invalidating the borrowed one.
/// Null stays null. Unlike `thaw_json_clone` this is not a deep copy.
///
/// # Safety
/// `value` must be null or point to a valid JSON `Value`.
#[no_mangle]
pub unsafe extern "C" fn thaw_json_share(value: *const Value) -> *mut Value {
    let Some(value) = (unsafe { value.as_ref() }) else {
        return std::ptr::null_mut();
    };
    leak(value.clone())
}

thread_local! {
    /// Native objects currently being converted to Json by the recursive-layout encoder, with the
    /// Json object built for each so far (see `thaw_recursive_lookup`).
    static RECURSIVE_ACTIVE: std::cell::RefCell<Vec<(usize, Value)>> = const { std::cell::RefCell::new(Vec::new()) };
}

/// The Json object under construction for native object `node`, shared (not copied), or null
/// when `node` is not being converted. A revisit during conversion is a reference cycle.
#[no_mangle]
pub extern "C" fn thaw_recursive_lookup(node: usize) -> *mut Value {
    RECURSIVE_ACTIVE.with(|active| {
        active
            .borrow()
            .iter()
            .find(|(candidate, _)| *candidate == node)
            .map_or(std::ptr::null_mut(), |(_, value)| leak(value.clone()))
    })
}

/// # Safety
/// `json` must point to a valid JSON `Value`.
#[no_mangle]
pub unsafe extern "C" fn thaw_recursive_register(node: usize, json: *const Value) {
    if let Some(json) = unsafe { json.as_ref() } {
        RECURSIVE_ACTIVE.with(|active| active.borrow_mut().push((node, json.clone())));
    }
}

#[no_mangle]
pub extern "C" fn thaw_recursive_unregister(node: usize) {
    RECURSIVE_ACTIVE.with(|active| {
        let mut active = active.borrow_mut();
        if let Some(index) = active.iter().rposition(|(candidate, _)| *candidate == node) {
            active.remove(index);
        }
    });
}

#[no_mangle]
/// `structuredClone` on a dynamic (`Json`-typed) value -- unlike this
/// file's derived `Clone` (which shares the same `Rc`-backed `Array`/
/// `Object` container, see `Value`'s own doc comment), this needs a
/// genuinely independent recursive copy so mutating the clone never
/// observably affects the original, matching the specification.
///
/// # Safety
/// `value` must be null or point to a valid JSON `Value`.
pub unsafe extern "C" fn thaw_json_clone(value: *const Value) -> *mut Value {
    let Some(value) = (unsafe { value.as_ref() }) else {
        return leak(Value::Null);
    };
    leak(value.deep_clone())
}

/// `structuredClone` of a dynamic value: like `thaw_json_clone`, but live host
/// objects become independent native copies instead of sharing the lease.
///
/// # Safety
/// `value` must be null or point to a valid JSON `Value`.
#[no_mangle]
pub unsafe extern "C" fn thaw_json_structured_clone(value: *const Value) -> *mut Value {
    let Some(value) = (unsafe { value.as_ref() }) else {
        return leak(Value::Null);
    };
    match structured_clone::clone_value(value, structured_clone::CloneMode::Structured) {
        Ok(clone) => leak(clone),
        Err(()) => std::ptr::null_mut(),
    }
}

fn number_value(value: f64) -> Value {
    if value.is_finite() && value.fract() == 0.0 && value.to_bits() != (-0.0f64).to_bits() {
        if value >= i64::MIN as f64 && value <= i64::MAX as f64 {
            return Value::Number((value as i64).into());
        }
        if value >= 0.0 && value <= u64::MAX as f64 {
            return Value::Number((value as u64).into());
        }
    }
    if let Some(number) = serde_json::Number::from_f64(value) {
        return Value::Number(number);
    }
    // `NaN`/`Infinity`/`-Infinity` have no JSON representation --
    // `serde_json::Number` structurally cannot hold one, so this used to
    // silently collapse to `Value::Null`, indistinguishable from a real
    // `null`. That broke every consumer that needs to tell them apart
    // (`typeof`, `===`, `Number.isNaN`, arithmetic coercion), even
    // though those consumers were already built to recognize the
    // sentinel below (`non_finite_number`, `json_to_number`,
    // `thaw_json_typeof`, `thaw_json_strict_equal`/`json_same_value_
    // zero` in thaw-runtime) -- it just wasn't being produced by this,
    // the main native f64-to-`Json` conversion path. Only
    // `platform_globals/dates.js`'s `__thaw_json_safe_stringify`
    // replacer (a JS-side `JSON.stringify` round-trip) tagged it,
    // covering values crossing the JS boundary but not an
    // ordinary `any`-typed `NaN`/`Infinity` constructed in compiled
    // code. Tag it here too, the exact same shape, so both paths agree.
    napi_non_finite_value(value)
}

fn napi_non_finite_value(value: f64) -> Value {
    let mut fields = Fields::new();
    let tag = if value.is_nan() {
        "NaN"
    } else if value > 0.0 {
        "Infinity"
    } else {
        "-Infinity"
    };
    fields.insert(
        b"$__thaw_non_finite$".to_vec(),
        (Value::String(tag.to_string().into())).into(),
    );
    brand_internal_value(Value::shared_object(fields))
}

fn array_index_key(key: &[u8]) -> Option<u32> {
    // an index key starts with a digit: most keys are rejected without a UTF-8 check or a parse
    if !key.first().is_some_and(u8::is_ascii_digit) {
        return None;
    }
    let text = std::str::from_utf8(key).ok()?;
    let index = text.parse::<u32>().ok()?;
    (index != u32::MAX && index.to_string() == text).then_some(index)
}

fn ordered_object_fields(fields: &Fields) -> Vec<(&Vec<u8>, &Value)> {
    let mut indices = Vec::new();
    let mut names = Vec::new();
    for (key, value) in fields {
        if let Some(index) = array_index_key(key) {
            indices.push((index, key, value));
        } else {
            names.push((key, &**value));
        }
    }
    indices.sort_by_key(|(index, _, _)| *index);
    indices
        .into_iter()
        .map(|(_, key, value)| (key, &**value))
        .chain(names)
        .collect()
}

/// A class `#private` member projected into a dynamic object keeps its mangled
/// slot name so brand checks and class round trips still find it, but it is
/// never an own property: public enumeration and `JSON.stringify` skip it.
fn is_private_slot_key(key: &[u8]) -> bool {
    key.starts_with(b"__thaw_private_")
}

type HiddenKey = (std::rc::Weak<SharedValue<Fields>>, Vec<u8>);

thread_local! {
    /// Own properties defined non-enumerable on a Json object (`Error.captureStackTrace`): the
    /// object (weakly, so a dead one never matches a reused address) and the key.
    static HIDDEN_KEYS: std::cell::RefCell<Vec<HiddenKey>> = const { std::cell::RefCell::new(Vec::new()) };
}

fn hide_key(object: &SharedObject, key: &[u8]) {
    HIDDEN_KEYS.with(|hidden| {
        let mut hidden = hidden.borrow_mut();
        hidden.retain(|(weak, _)| weak.strong_count() > 0);
        if !hidden
            .iter()
            .any(|(weak, hidden_key)| weak.as_ptr() == Rc::as_ptr(object) && hidden_key == key)
        {
            hidden.push((Rc::downgrade(object), key.to_vec()));
        }
    });
}

fn key_is_hidden(object: &SharedObject, key: &[u8]) -> bool {
    HIDDEN_KEYS.with(|hidden| {
        let hidden = hidden.borrow();
        !hidden.is_empty()
            && hidden.iter().any(|(weak, hidden_key)| {
                weak.as_ptr() == Rc::as_ptr(object) && weak.strong_count() > 0 && hidden_key == key
            })
    })
}

/// Enumerable own fields in property order (non-enumerable ones are left out).
fn ordered_object_fields_shared(fields: &SharedObject) -> Vec<(&Vec<u8>, &Value)> {
    let mut entries = ordered_object_fields(unsafe { &*fields.get() });
    entries.retain(|(key, _)| !key_is_hidden(fields, key));
    entries
}

// NOTE: `ordered_json` deliberately does NOT special-case the
// napi-undefined sentinel (e.g. to omit a sentinel-valued object field
// or null a sentinel-valued array element the way real `JSON.stringify`
// treats a real `undefined`) -- an earlier version of this fix did, but
// `thaw_json_stringify` (which this function backs) is not only reached
// by user-facing `JSON.stringify(...)` calls: it's *also* the mechanism
// several dynamic-call argument/result marshaling paths use internally
// to serialize a value (often nested inside a fresh single-element
// array, e.g. `compile_set_dynamic_property_json`,
// `crates/thaw-llvm/src/hir_codegen/invocations/dynamic_calls.rs`)
// before handing it to the live JS engine, whose own deserializer
// specifically looks for the sentinel's exact shape to revive a real
// `undefined` argument. Omitting/nulling it here would silently corrupt
// that unrelated, pervasive mechanism instead -- confirmed by a real
// regression in existing tests (`a_bare_undefined_literal_can_be_
// passed_as_a_dynamic_call_argument` and its `Optional`-typed sibling,
// `crates/thaw-cli/src/tests/registry_fallback/classes_and_values.rs`)
// when this was tried. `thaw_json_stringify_public` (below) is the
// sentinel-aware sibling that's actually safe to use for a real
// `JSON.stringify(...)` call, precisely because it's reached *only*
// from there -- see its own doc comment.
fn ordered_json(value: &Value) -> Value {
    if DATE_WIRE.with(Cell::get) {
        if let Value::Bytes(bytes) = value {
            return bytes_call_argument(bytes);
        }
    }
    if let Some(wrapper) = bytes_stringify_form(value) {
        return ordered_json(&wrapper);
    }
    let Some(_ancestor) = stringify_ancestor(value) else {
        return Value::Null;
    };
    if DATE_WIRE.with(Cell::get) && thaw_json_is_date_shape(value as *const Value) == 1 {
        let time = thaw_json_date_timestamp(value as *const Value);
        let time = if time.is_finite() {
            number_value(time)
        } else {
            Value::String("NaN".into())
        };
        let mut node = vec![(b"__thaw_tjs_date__".to_vec(), time)];
        if let Some(identity) = object_identity_key(value) {
            let id = DATE_IDS.with(|ids| {
                let mut ids = ids.borrow_mut();
                let next = ids.len() as u64 + 1;
                *ids.entry(identity).or_insert(next)
            });
            node.push((b"__thaw_tjs_id__".to_vec(), number_value(id as f64)));
        }
        return Value::shared_object(node.into_iter().collect());
    }
    // A Json copy of an Error names its live Error: the props assigned since the copy was made
    // (`e.code = ...` on an `any`) live in that Error's side table, so thaw-js gets the live text.
    if DATE_WIRE.with(Cell::get) {
        if let Some(live) = error_ref(value).map(|error| {
            let bytes = unsafe { CStr::from_ptr(thaw_error_json_text(error)) }.to_bytes();
            String::from_utf8_lossy(bytes).into_owned()
        }) {
            return Value::String(live.into());
        }
    }
    // A BigInt crosses as `{"__thaw_tjs_bigint__": "<decimal>"}` and a negative zero or a
    // non-finite number as `{"__thaw_tjs_num__": "-0" | "NaN" | "Infinity" | "-Infinity"}`,
    // which JSON numbers cannot carry, so thaw-js revives them.
    if DATE_WIRE.with(Cell::get) {
        if let Some(number) = non_finite_number(value) {
            return Value::shared_object(Fields::from([(
                b"__thaw_tjs_num__".to_vec(),
                Value::String(non_finite_display(number).into()),
            )]));
        }
        match value {
            Value::BigInt(decimal) => {
                return Value::shared_object(Fields::from([(
                    b"__thaw_tjs_bigint__".to_vec(),
                    Value::String(decimal.clone().into()),
                )]));
            }
            Value::Number(number)
                if number
                    .as_f64()
                    .is_some_and(|x| x == 0.0 && x.is_sign_negative()) =>
            {
                return Value::shared_object(Fields::from([(
                    b"__thaw_tjs_num__".to_vec(),
                    Value::String("-0".into()),
                )]));
            }
            _ => {}
        }
    }
    // A branded Map/Set wrapper crosses as `{"__thaw_tjs_map__": [[k, v], ...]}` /
    // `{"__thaw_tjs_set__": [v, ...]}` so thaw-js rebuilds a real `Map`/`Set`.
    if DATE_WIRE.with(Cell::get) && is_branded_wrapper(value) {
        if let Some(fields) = value.as_object() {
            if let Some(entries) = fields.get(b"__thaw_map_entries__".as_slice()) {
                return Value::shared_object(Fields::from([(
                    b"__thaw_tjs_map__".to_vec(),
                    ordered_json(entries),
                )]));
            }
            if let Some(values) = fields.get(b"__thaw_set_values__".as_slice()) {
                return Value::shared_object(Fields::from([(
                    b"__thaw_tjs_set__".to_vec(),
                    ordered_json(values),
                )]));
            }
        }
    }
    // A branded Buffer wrapper (`{"type":"Buffer","data":[...]}`, see `coercions.rs`) crosses as
    // `{"__thaw_tjs_bytes__": {"k":"Buffer","data":[...]}}` so thaw-js rebuilds a real `Buffer`
    // instead of a plain object. The kind is always `Buffer` on this path.
    if DATE_WIRE.with(Cell::get)
        && is_branded_wrapper(value)
        && buffer_shape_legacy(value as *const Value) == 1
    {
        if let Some(data) = value
            .as_object()
            .and_then(|fields| fields.get(b"data".as_slice()))
        {
            return Value::shared_object(Fields::from([(
                b"__thaw_tjs_bytes__".to_vec(),
                Value::shared_object(Fields::from([
                    (b"k".to_vec(), Value::String("Buffer".into())),
                    (b"data".to_vec(), ordered_json(data)),
                ])),
            )]));
        }
    }
    // A thaw-js call argument keeps every live Host lease (id != 0) as a handle, never a copy: thaw-js
    // resolves `{"__thaw_tjs_handle__": id}` back to the same object (thaw-js `to_value`).
    if DATE_WIRE.with(Cell::get) {
        if let Value::Host(lease) = value {
            if lease.handle != 0 {
                return Value::shared_object(Fields::from([(
                    b"__thaw_tjs_handle__".to_vec(),
                    number_value(lease.handle as f64),
                )]));
            }
        }
    }
    match value {
        Value::Object(fields) => Value::shared_object(
            ordered_object_fields_shared(fields)
                .into_iter()
                .map(|(key, value)| (key.clone(), ordered_json(value)))
                .collect(),
        ),
        Value::Array(items) => Value::shared_array(
            shared_array_ref(items)
                .iter()
                .enumerate()
                .map(|(index, item)| {
                    // a thaw-js argument keeps a sparse array's holes as `{"__thaw_tjs_hole__": 1}`
                    if DATE_WIRE.with(Cell::get) && !array_has_index(items, index) {
                        return Value::shared_object(Fields::from([(
                            b"__thaw_tjs_hole__".to_vec(),
                            number_value(1.0),
                        )]));
                    }
                    ordered_json(item)
                })
                .collect(),
        ),
        other => other.clone(),
    }
}

/// Like `ordered_json`, but matches real `JSON.stringify`'s own treatment
/// of a genuinely `undefined` *nested* value: an object field whose value
/// is the napi-undefined sentinel is omitted entirely (`JSON.stringify({a:
/// 1, b: undefined})` -> `{"a":1}`), and an array element that's the
/// sentinel is replaced with `null` (`JSON.stringify([1, undefined, 3])`
/// -> `[1,null,3]`) -- JS's own real object-vs-array asymmetry for
/// `undefined`. Only ever called from `thaw_json_stringify_public` and
/// the other user-facing `JSON.stringify` variants
/// (`stringify_with_indent`/`filtered_json_omitting_undefined`), never
/// from the internal marshaling paths that need the sentinel preserved
/// verbatim -- see `ordered_json`'s own doc comment for why those two
/// audiences can't share one implementation. The bare top-level case
/// (the `JSON.stringify` argument itself, not nested, *is* the
/// sentinel) is handled by this function's three callers themselves,
/// before they ever reach here -- see `top_level_undefined_string`'s
/// own doc comment.
fn ordered_json_omitting_undefined(value: &Value) -> Value {
    if let Some(wrapper) = bytes_stringify_form(value) {
        return ordered_json_omitting_undefined(&wrapper);
    }
    if non_finite_number(value).is_some() {
        return Value::Null;
    }
    match date_iso_string(value) {
        Some(Some(iso)) => return Value::String(iso.into()),
        Some(None) => return Value::Null,
        None => {}
    }
    let Some(_ancestor) = stringify_ancestor(value) else {
        return Value::Null;
    };
    match value {
        Value::Object(_) if is_thaw_internal_wrapper(value) => Value::shared_object(Fields::new()),
        Value::Object(fields) => Value::shared_object(
            ordered_object_fields_shared(fields)
                .into_iter()
                .filter(|(key, value)| {
                    !is_private_slot_key(key)
                        && !is_symbol_key_wire(key)
                        && !is_json_undefined(value)
                })
                .map(|(key, value)| {
                    let value = if non_finite_number(value).is_some() {
                        Value::Null
                    } else {
                        ordered_json_omitting_undefined(value)
                    };
                    (key.clone(), value)
                })
                .collect(),
        ),
        Value::Array(items) => Value::shared_array(
            shared_array_ref(items)
                .iter()
                .map(|item| {
                    if is_json_undefined(item) || non_finite_number(item).is_some() {
                        Value::Null
                    } else {
                        ordered_json_omitting_undefined(item)
                    }
                })
                .collect(),
        ),
        // A Json copy of an Error stringifies as its live own enumerable props, like the Error.
        Value::String(_) if error_ref(value).is_some() && !ERROR_REFS_AS_TEXT.with(Cell::get) => {
            Value::shared_object(
                enumerable_entries(value)
                    .into_iter()
                    .filter(|(_, value)| !is_json_undefined(value))
                    .map(|(key, value)| (key, ordered_json_omitting_undefined(&value)))
                    .collect(),
            )
        }
        other => other.clone(),
    }
}

/// Sentinel-aware sibling of `filtered_json`, for the same reason
/// `ordered_json_omitting_undefined` exists alongside `ordered_json` --
/// backs `JSON.stringify(value, [keys])`/`JSON.stringify(value, [keys],
/// space)`, both exclusively user-facing call forms.
fn filtered_json_omitting_undefined(value: &Value, keys: &[Vec<u8>]) -> Value {
    if non_finite_number(value).is_some() {
        return Value::Null;
    }
    // `Date.prototype.toJSON` runs before the replacer-keys `PropertyList`
    // filter even applies (the filter only ever narrows an *object*'s own
    // enumerable keys) -- a `Date` argument (or nested field) stringifies
    // to its ISO string exactly like the no-replacer form, confirmed
    // against real Node (`JSON.stringify(date, ["timestamp"])` still
    // gives the plain ISO string, not `{"timestamp":...}`).
    match date_iso_string(value) {
        Some(Some(iso)) => return Value::String(iso.into()),
        Some(None) => return Value::Null,
        None => {}
    }
    let Some(_ancestor) = stringify_ancestor(value) else {
        return Value::Null;
    };
    match value {
        // The `PropertyList` filter's own `[[Get]]` walks the prototype
        // chain for each requested key -- unlike the no-replacer form
        // (which only ever asks "does this wrapper have any *own*
        // enumerable properties" -- none, so always `{}`), a replacer-
        // keys array can name a *prototype accessor* (`RegExp.prototype.
        // source`/`Map.prototype.size`/...), which real `[[Get]]` still
        // invokes and includes if present. `regexp_wrapper_property`/
        // `map_or_set_wrapper_size` are the same accessor-emulation
        // helpers `thaw_json_get` already uses for a direct `re.source`/
        // `m.size` read on a bare `any`-typed value -- reused here
        // instead of the previous unconditional empty object, matching
        // real Node exactly for the common requested keys (`source`/
        // `flags`/`lastIndex`/`global`/etc. for a RegExp, `size` for a
        // Map/Set). A key that resolves to nothing (no such accessor,
        // e.g. `["a"]` against a Map) is omitted, matching a real
        // `undefined` `[[Get]]` result being skipped by `JSON.stringify`.
        // A replacer list uses [[Get]], including collection accessors and added properties.
        Value::Host(lease) if host_query(lease, 24).is_some_and(|kind| !kind.is_empty()) => {
            let mut fields = Fields::new();
            for key in keys {
                if HOST_ERROR.with(|error| error.borrow().is_some()) {
                    break;
                }
                let resolved = host_get_property(lease, key);
                if HOST_ERROR.with(|error| error.borrow().is_some()) {
                    break;
                }
                if !is_json_undefined(&resolved) {
                    fields.insert(
                        key.clone(),
                        (filtered_json_omitting_undefined(&resolved, keys)).into(),
                    );
                }
            }
            Value::shared_object(fields)
        }
        Value::Object(_) if is_thaw_internal_wrapper(value) => Value::shared_object(
            keys.iter()
                .filter_map(|key| {
                    let resolved =
                        regexp_wrapper_property(value, &wtf8_to_string(key)).or_else(|| {
                            (key.as_slice() == b"size")
                                .then(|| map_or_set_wrapper_size(value))
                                .flatten()
                        })?;
                    if is_json_undefined(&resolved) {
                        return None;
                    }
                    let resolved = if non_finite_number(&resolved).is_some() {
                        Value::Null
                    } else {
                        resolved
                    };
                    Some((key.clone(), resolved))
                })
                .collect(),
        ),
        Value::Object(fields) => Value::shared_object(
            keys.iter()
                .filter_map(|key| {
                    let value = shared_object_ref(fields).get(key.as_slice())?;
                    if is_json_undefined(value) {
                        return None;
                    }
                    let value = if non_finite_number(value).is_some() {
                        Value::Null
                    } else {
                        filtered_json_omitting_undefined(value, keys)
                    };
                    Some((key.clone(), value))
                })
                .collect(),
        ),
        Value::Array(items) => Value::shared_array(
            shared_array_ref(items)
                .iter()
                .map(|item| {
                    if is_json_undefined(item) || non_finite_number(item).is_some() {
                        Value::Null
                    } else {
                        filtered_json_omitting_undefined(item, keys)
                    }
                })
                .collect(),
        ),
        other => other.clone(),
    }
}

#[no_mangle]
/// Encodes UTF-16 code units to WTF-8, combining a valid surrogate pair
/// into one astral code point and leaving a lone surrogate as a 3-byte
/// sequence.
fn wtf8_encode_utf16(units: &[u16]) -> Vec<u8> {
    fn push(bytes: &mut Vec<u8>, code: u32) {
        if code < 0x80 {
            bytes.push(code as u8);
        } else if code < 0x800 {
            bytes.push(0xC0 | (code >> 6) as u8);
            bytes.push(0x80 | (code & 0x3F) as u8);
        } else if code < 0x10000 {
            bytes.push(0xE0 | (code >> 12) as u8);
            bytes.push(0x80 | ((code >> 6) & 0x3F) as u8);
            bytes.push(0x80 | (code & 0x3F) as u8);
        } else {
            bytes.push(0xF0 | (code >> 18) as u8);
            bytes.push(0x80 | ((code >> 12) & 0x3F) as u8);
            bytes.push(0x80 | ((code >> 6) & 0x3F) as u8);
            bytes.push(0x80 | (code & 0x3F) as u8);
        }
    }
    let mut bytes = Vec::with_capacity(units.len());
    let mut index = 0;
    while index < units.len() {
        let unit = units[index];
        if (0xD800..=0xDBFF).contains(&unit)
            && index + 1 < units.len()
            && (0xDC00..=0xDFFF).contains(&units[index + 1])
        {
            let code = 0x10000
                + ((u32::from(unit) - 0xD800) << 10)
                + (u32::from(units[index + 1]) - 0xDC00);
            push(&mut bytes, code);
            index += 2;
        } else {
            push(&mut bytes, u32::from(unit));
            index += 1;
        }
    }
    bytes
}

/// A minimal JSON parser producing this module's own `Value` directly.
/// `serde_json` is unusable for `JSON.parse` here because it rejects a
/// lone-surrogate `\uXXXX` escape (turning `JSON.parse('"\\ud800"')` into
/// `null`); this parser keeps it as a `Value::Wtf8`.
struct JsonParser<'a> {
    bytes: &'a [u8],
    position: usize,
}

impl<'a> JsonParser<'a> {
    fn new(bytes: &'a [u8]) -> Self {
        Self { bytes, position: 0 }
    }

    fn peek(&self) -> Option<u8> {
        self.bytes.get(self.position).copied()
    }

    fn skip_whitespace(&mut self) {
        while let Some(byte) = self.peek() {
            if matches!(byte, b' ' | b'\t' | b'\n' | b'\r') {
                self.position += 1;
            } else {
                break;
            }
        }
    }

    fn parse(&mut self) -> Option<Value> {
        self.skip_whitespace();
        let value = self.parse_value()?;
        self.skip_whitespace();
        (self.position == self.bytes.len()).then_some(value)
    }

    fn parse_value(&mut self) -> Option<Value> {
        self.skip_whitespace();
        match self.peek()? {
            b'{' => self.parse_object(),
            b'[' => self.parse_array(),
            b'"' => self.parse_string(),
            b't' => self.consume(b"true").map(|_| Value::Bool(true)),
            b'f' => self.consume(b"false").map(|_| Value::Bool(false)),
            b'n' => self.consume(b"null").map(|_| Value::Null),
            _ => self.parse_number(),
        }
    }

    fn consume(&mut self, literal: &[u8]) -> Option<()> {
        self.bytes[self.position..]
            .starts_with(literal)
            .then(|| self.position += literal.len())
    }

    fn parse_number(&mut self) -> Option<Value> {
        let start = self.position;
        while let Some(byte) = self.peek() {
            if matches!(byte, b'-' | b'+' | b'.' | b'e' | b'E' | b'0'..=b'9') {
                self.position += 1;
            } else {
                break;
            }
        }
        let text = std::str::from_utf8(&self.bytes[start..self.position]).ok()?;
        if !valid_json_number(text.as_bytes()) {
            return None;
        }
        if text == "-0" {
            return Some(number_value(-0.0));
        }
        match serde_json::from_str::<serde_json::Number>(text) {
            Ok(number) => Some(Value::Number(number)),
            Err(_) => text.parse::<f64>().ok().map(number_value),
        }
    }

    fn parse_string(&mut self) -> Option<Value> {
        // Current byte is the opening quote.
        self.position += 1;
        // Fast path: no escape and no control byte before the closing quote, and valid UTF-8, is the string as is.
        // Anything else (an escape, an invalid byte that decodes to U+FFFD, a malformed string) takes the unit loop.
        let start = self.position;
        let run = self.bytes[start..]
            .iter()
            .position(|&byte| byte == b'"' || byte == b'\\' || byte < 0x20);
        if let Some(run) = run.filter(|&run| self.bytes[start + run] == b'"') {
            if let Ok(text) = std::str::from_utf8(&self.bytes[start..start + run]) {
                self.position = start + run + 1;
                return Some(Value::String(text.to_owned().into()));
            }
        }
        let mut units: Vec<u16> = Vec::new();
        loop {
            match self.peek()? {
                b'"' => {
                    self.position += 1;
                    break;
                }
                b'\\' => {
                    self.position += 1;
                    let escape = self.peek()?;
                    self.position += 1;
                    match escape {
                        b'"' => units.push(0x22),
                        b'\\' => units.push(0x5C),
                        b'/' => units.push(0x2F),
                        b'b' => units.push(0x08),
                        b'f' => units.push(0x0C),
                        b'n' => units.push(0x0A),
                        b'r' => units.push(0x0D),
                        b't' => units.push(0x09),
                        b'u' => units.push(self.parse_hex4()?),
                        _ => return None,
                    }
                }
                0x00..=0x1F => return None,
                _ => {
                    let (width, code) = self.decode_utf8()?;
                    if code >= 0x10000 {
                        let code = code - 0x10000;
                        units.push(0xD800 + (code >> 10) as u16);
                        units.push(0xDC00 + (code & 0x3FF) as u16);
                    } else {
                        units.push(code as u16);
                    }
                    self.position += width;
                }
            }
        }
        // A lone surrogate survives as `Value::Wtf8`; otherwise a plain
        // `String`.
        let lone = units.iter().enumerate().any(|(index, &unit)| {
            if !(0xD800..=0xDFFF).contains(&unit) {
                return false;
            }
            if (0xD800..=0xDBFF).contains(&unit) {
                // High surrogate: paired when the next unit is a low one.
                !units
                    .get(index + 1)
                    .is_some_and(|next| (0xDC00..=0xDFFF).contains(next))
            } else {
                // Low surrogate: paired when the previous unit is a high one.
                !(index > 0 && (0xD800..=0xDBFF).contains(&units[index - 1]))
            }
        });
        if lone {
            Some(Value::Wtf8(wtf8_encode_utf16(&units)))
        } else {
            String::from_utf16(&units)
                .ok()
                .map(|text| Value::String(text.into()))
        }
    }

    fn parse_hex4(&mut self) -> Option<u16> {
        let mut value = 0u16;
        for _ in 0..4 {
            let digit = (self.peek()? as char).to_digit(16)? as u16;
            value = value * 16 + digit;
            self.position += 1;
        }
        Some(value)
    }

    fn decode_utf8(&self) -> Option<(usize, u32)> {
        let bytes = &self.bytes[self.position..];
        let first = *bytes.first()?;
        let continuation = |byte: u8| byte & 0xC0 == 0x80;
        if first < 0x80 {
            Some((1, u32::from(first)))
        } else if (0xC2..=0xDF).contains(&first) && bytes.len() >= 2 && continuation(bytes[1]) {
            Some((
                2,
                ((u32::from(first) & 0x1F) << 6) | (u32::from(bytes[1]) & 0x3F),
            ))
        } else if (0xE0..=0xEF).contains(&first)
            && bytes.len() >= 3
            && continuation(bytes[1])
            && continuation(bytes[2])
        {
            Some((
                3,
                ((u32::from(first) & 0x0F) << 12)
                    | ((u32::from(bytes[1]) & 0x3F) << 6)
                    | (u32::from(bytes[2]) & 0x3F),
            ))
        } else if (0xF0..=0xF4).contains(&first)
            && bytes.len() >= 4
            && continuation(bytes[1])
            && continuation(bytes[2])
            && continuation(bytes[3])
        {
            Some((
                4,
                ((u32::from(first) & 0x07) << 18)
                    | ((u32::from(bytes[1]) & 0x3F) << 12)
                    | ((u32::from(bytes[2]) & 0x3F) << 6)
                    | (u32::from(bytes[3]) & 0x3F),
            ))
        } else {
            Some((1, 0xFFFD))
        }
    }

    fn parse_array(&mut self) -> Option<Value> {
        self.position += 1; // '['
        let mut items = Vec::new();
        self.skip_whitespace();
        if self.peek()? == b']' {
            self.position += 1;
            return Some(Value::shared_array(items));
        }
        loop {
            items.push((self.parse_value()?).into());
            self.skip_whitespace();
            match self.peek()? {
                b',' => self.position += 1,
                b']' => {
                    self.position += 1;
                    break;
                }
                _ => return None,
            }
        }
        Some(Value::shared_array(items))
    }

    fn parse_object(&mut self) -> Option<Value> {
        self.position += 1; // '{'
        let mut fields = Fields::new();
        self.skip_whitespace();
        if self.peek()? == b'}' {
            self.position += 1;
            return Some(Value::shared_object(fields));
        }
        // Most parsed objects have a few keys: one allocation of the hash table and the entries up front instead
        // of the grow-and-rehash steps of 3 -> 7 -> 14 buckets.
        fields.reserve(4);
        loop {
            self.skip_whitespace();
            if self.peek()? != b'"' {
                return None;
            }
            let key = match self.parse_string()? {
                // valid UTF-8 is already its own canonical (WTF-8) form
                Value::String(text) => text.into_string().into_bytes(),
                Value::Wtf8(bytes) => canonical_key(&bytes),
                _ => return None,
            };
            self.skip_whitespace();
            if self.peek()? != b':' {
                return None;
            }
            self.position += 1;
            let value = self.parse_value()?;
            fields.insert(key, (value).into());
            self.skip_whitespace();
            match self.peek()? {
                b',' => self.position += 1,
                b'}' => {
                    self.position += 1;
                    break;
                }
                _ => return None,
            }
        }
        Some(Value::shared_object(fields))
    }
}

fn valid_json_number(bytes: &[u8]) -> bool {
    let mut index = usize::from(bytes.first() == Some(&b'-'));
    if bytes.get(index) == Some(&b'0') {
        index += 1;
    } else {
        let start = index;
        while bytes.get(index).is_some_and(|byte| byte.is_ascii_digit()) {
            index += 1;
        }
        if index == start || bytes[start] == b'0' {
            return false;
        }
    }
    if bytes.get(index) == Some(&b'.') {
        index += 1;
        let start = index;
        while bytes.get(index).is_some_and(|byte| byte.is_ascii_digit()) {
            index += 1;
        }
        if index == start {
            return false;
        }
    }
    if matches!(bytes.get(index), Some(&b'e' | &b'E')) {
        index += 1;
        if matches!(bytes.get(index), Some(&b'+' | &b'-')) {
            index += 1;
        }
        let start = index;
        while bytes.get(index).is_some_and(|byte| byte.is_ascii_digit()) {
            index += 1;
        }
        if index == start {
            return false;
        }
    }
    index == bytes.len()
}

/// Charges the arena's reset trigger for the Json tree decoded from `text`.
fn note_parsed_bytes(text: &[u8]) {
    if thaw_arena::reclaim_armed() {
        // ponytail: ~8x text size approximates the Rc tree; replace with a real size walk if it matters
        thaw_arena::note_external_bytes(text.len().saturating_mul(8));
    }
}

#[no_mangle]
pub extern "C" fn thaw_json_parse(text: *const c_char) -> *mut Value {
    let bytes = unsafe { CStr::from_ptr(text) }.to_bytes();
    note_parsed_bytes(bytes);
    let value = JsonParser::new(bytes).parse();
    PARSE_ERROR.with(|error| error.set(value.is_none()));
    let value = value.unwrap_or(Value::Null);
    // Only text carrying the marker pays for the walk (plain results never do).
    if bytes
        .windows(NULL_PROTO_WIRE_KEY.len())
        .any(|window| window == NULL_PROTO_WIRE_KEY)
    {
        adopt_null_protos(&value);
    }
    leak(value)
}

/// The marker key a thaw-js `Object.create(null)` object carries on the wire (`from_value`).
const NULL_PROTO_WIRE_KEY: &[u8] = b"__thaw_tjs_nullproto__";

/// Removes the null-prototype marker from every object in `value` and records a `null` prototype
/// for it, so it inspects as `[Object: null prototype]`. The object's identity (its `Rc`) is kept.
fn adopt_null_protos(value: &Value) {
    match value {
        Value::Array(items) => {
            for item in shared_array_ref(items) {
                adopt_null_protos(item);
            }
        }
        Value::Object(fields) => {
            for item in shared_object_ref(fields).values() {
                adopt_null_protos(item);
            }
            if shared_object_ref(fields).contains_key(NULL_PROTO_WIRE_KEY) {
                shared_object_ref_mut(fields).shift_remove(NULL_PROTO_WIRE_KEY);
                let identity = Rc::as_ptr(fields) as usize;
                PROTOTYPES.with(|table| table.borrow_mut().insert(identity, Value::Null));
            }
        }
        _ => {}
    }
}

/// `thaw_json_parse` for the text of a caught error's own property
/// (`__thaw_error_property_json`): framed error strings inside it, such as the
/// entries of an `AggregateError.errors` array, become Error objects.
#[no_mangle]
pub extern "C" fn thaw_json_parse_error_property(text: *const c_char) -> *mut Value {
    let bytes = unsafe { CStr::from_ptr(text) }.to_bytes();
    let value = JsonParser::new(bytes).parse();
    PARSE_ERROR.with(|error| error.set(value.is_none()));
    // A stored thaw-js handle marker (`error_prop_handle_marker`) reads back as its live object.
    let value = live_handle_prop(value.unwrap_or(Value::Null));
    // A stored Error that is still alive stays that Error, so `err.cause.stack = x` edits it.
    if error_ref(&value).is_some() {
        return leak(value);
    }
    leak(revive_framed_errors(value))
}

enum DestroyNode {
    Array(SharedArray),
    Object(SharedObject),
}

impl DestroyNode {
    fn strong_count(&self) -> usize {
        match self {
            Self::Array(items) => Rc::strong_count(items),
            Self::Object(fields) => Rc::strong_count(fields),
        }
    }

    /// The container children (the only values the graph analysis follows); scalar children are not cloned.
    fn values(&self) -> Vec<Slot> {
        let is_container = |value: &&Slot| matches!(&***value, Value::Array(_) | Value::Object(_));
        match self {
            Self::Array(items) => shared_array_ref(items)
                .iter()
                .filter(is_container)
                .cloned()
                .collect(),
            Self::Object(fields) => shared_object_ref(fields)
                .values()
                .filter(is_container)
                .cloned()
                .collect(),
        }
    }

    fn for_each_slot(&self, visit: impl FnMut(&Slot)) {
        match self {
            Self::Array(items) => shared_array_ref(items).iter().for_each(visit),
            Self::Object(fields) => shared_object_ref(fields).values().for_each(visit),
        }
    }

    fn take_values(&self) -> Vec<Slot> {
        match self {
            Self::Array(items) => std::mem::take(&mut *shared_array_ref_mut(items)),
            Self::Object(fields) => std::mem::take(&mut *shared_object_ref_mut(fields))
                .into_iter()
                .map(|(_, value)| value)
                .collect(),
        }
    }

    fn take_napi_lease(&self) -> Option<Rc<NapiLease>> {
        match self {
            Self::Array(_) => None,
            Self::Object(fields) => fields.napi_lease.borrow_mut().take(),
        }
    }
}

/// True when no container below `root` has a second owner and none points back at `root`.
/// Then the graph holds no cycle and no alias of its inner nodes: the Box drop frees exactly
/// what only it owns (the whole tree, or nothing if `root` has an outside owner), so
/// `release_isolated_json_cycles` has nothing to analyse. Host/N-API leases and prototype
/// entries, whose release can re-enter, always take the full path.
fn is_unshared_tree(root: &Value) -> bool {
    if PROTOTYPES.with(|table| !table.borrow().is_empty()) {
        return false;
    }
    let root_identity = object_identity_key(root);
    // Each child is judged when it is reached, so a root with many children and one still-shared child (every alias
    // Box of a big array that other Boxes still hold elements of) stops at that child instead of queueing them all.
    // Children are visited last to first: the most recently added element is the one most likely still shared.
    let child_ok = |child: &Value| match child {
        Value::Array(items) => {
            Rc::strong_count(items) == 1
                && Some(Rc::as_ptr(items) as usize) != root_identity
                && items.napi_lease.borrow().is_none()
        }
        Value::Object(fields) => {
            Rc::strong_count(fields) == 1
                && Some(Rc::as_ptr(fields) as usize) != root_identity
                && fields.napi_lease.borrow().is_none()
        }
        Value::Host(_) => false,
        _ => true,
    };
    let root_ok = match root {
        Value::Array(items) => items.napi_lease.borrow().is_none(),
        Value::Object(fields) => fields.napi_lease.borrow().is_none(),
        Value::Host(_) => false,
        _ => true,
    };
    if !root_ok {
        return false;
    }
    let mut stack = vec![root];
    while let Some(value) = stack.pop() {
        match value {
            Value::Array(items) => {
                for child in unsafe { &*items.get() }.iter().map(|slot| &**slot).rev() {
                    if !child_ok(child) {
                        return false;
                    }
                    if matches!(child, Value::Array(_) | Value::Object(_)) {
                        stack.push(child);
                    }
                }
            }
            Value::Object(fields) => {
                for child in unsafe { &*fields.get() }.values().map(|slot| &**slot).rev() {
                    if !child_ok(child) {
                        return false;
                    }
                    if matches!(child, Value::Array(_) | Value::Object(_)) {
                        stack.push(child);
                    }
                }
            }
            _ => {}
        }
    }
    true
}

// A graph result may contain native Rc cycles, including a HostLease inside
// one of the cycle's fields. Dropping the Box alone cannot release them. Count
// edges within the reachable component, then keep every node reachable from
// another live Box/alias. Only the isolated remainder may have edges severed.
// The prototype side table owns real Value clones, so it participates as an
// outgoing edge from its key's object rather than looking like an outside root.
/// Whether the edges between `nodes` form a DAG (Kahn's algorithm over the in-degrees in `internal`).
fn graph_is_acyclic(
    nodes: &PtrMap<DestroyNode>,
    edges: &PtrMap<Vec<usize>>,
    internal: &PtrMap<usize>,
) -> bool {
    let mut in_degree: PtrMap<usize> = nodes
        .keys()
        .map(|identity| {
            (
                *identity,
                internal.get(identity).copied().unwrap_or_default(),
            )
        })
        .collect();
    let mut ready: Vec<usize> = in_degree
        .iter()
        .filter(|(_, degree)| **degree == 0)
        .map(|(identity, _)| *identity)
        .collect();
    let mut removed = 0usize;
    while let Some(identity) = ready.pop() {
        removed += 1;
        for target in edges.get(&identity).into_iter().flatten() {
            if let Some(degree) = in_degree.get_mut(target) {
                *degree -= 1;
                if *degree == 0 {
                    ready.push(*target);
                }
            }
        }
    }
    removed == nodes.len()
}

fn remember_acyclic(containers: impl Iterator<Item = usize>) {
    let epoch = GRAPH_EPOCH.with(Cell::get);
    ACYCLIC.with(|proved| {
        let mut proved = proved.borrow_mut();
        if proved.0 != epoch {
            proved.0 = epoch;
            proved.1.clear();
        }
        proved.1.extend(containers);
    });
}

/// True when `root` was proved to reach no cycle and no Json container was mutated since.
fn acyclic_verdict_holds(root: &Value) -> bool {
    if PROTOTYPES.with(|table| !table.borrow().is_empty()) {
        return false;
    }
    let epoch = GRAPH_EPOCH.with(Cell::get);
    object_identity_key(root).is_some_and(|identity| {
        ACYCLIC.with(|proved| {
            let proved = proved.borrow();
            proved.0 == epoch && proved.1.contains(&identity)
        })
    })
}

fn release_isolated_json_cycles(root: &Value) {
    if is_unshared_tree(root) {
        return;
    }
    // many Boxes alias one big container (every `rows.push(..)` shares it): once its graph is known to be acyclic
    // and nothing mutated it since, no destroy of another alias has anything to sever
    if acyclic_verdict_holds(root) {
        return;
    }
    sever_isolated_json_graph(
        vec![(root.clone()).into()],
        object_identity_key(root),
        Some(root),
        Vec::new(),
        Vec::new(),
    );
}

/// The analysis behind `release_isolated_json_cycles`: from `initial` (owned references this destroy consumes), find
/// every container that no live owner outside the reachable component holds and sever its edges. `root_identity` is
/// the container whose Box this destroy is also consuming (one more owned reference); `verdict_root` is where an
/// acyclic proof may be remembered. `extra_hosts` / `extra_leases` were collected by the caller and are released last,
/// after every graph owner is gone.
fn sever_isolated_json_graph(
    initial: Vec<Slot>,
    root_identity: Option<usize>,
    verdict_root: Option<&Value>,
    extra_hosts: Vec<Rc<HostLease>>,
    extra_leases: Vec<Rc<NapiLease>>,
) {
    let mut nodes = PtrMap::<DestroyNode>::default();
    let mut edges = PtrMap::<Vec<usize>>::default();
    let mut pending = initial;
    while let Some(value) = pending.pop().map(Slot::into_value) {
        let Some(identity) = object_identity_key(&value) else {
            continue;
        };
        if nodes.contains_key(&identity) {
            continue;
        }
        let node = match value {
            Value::Array(items) => DestroyNode::Array(items),
            Value::Object(fields) => DestroyNode::Object(fields),
            Value::Host(_) => continue,
            _ => continue,
        };
        let mut children = node.values();
        if let Some(prototype) = PROTOTYPES.with(|table| table.borrow().get(&identity).cloned()) {
            children.push((prototype).into());
        }
        edges.insert(
            identity,
            children
                .iter()
                .filter_map(|child| object_identity_key(child))
                .collect(),
        );
        nodes.insert(identity, node);
        pending.extend(children);
    }

    let mut internal = PtrMap::<usize>::default();
    for targets in edges.values() {
        for target in targets {
            if nodes.contains_key(target) {
                *internal.entry(*target).or_default() += 1;
            }
        }
    }
    // Without prototype entries and host-linked containers, severing edges only matters for a cycle: an acyclic graph
    // is freed by the ordinary drop of the Box and its Rcs
    if PROTOTYPES.with(|table| table.borrow().is_empty())
        && nodes.values().all(|node| match node {
            DestroyNode::Array(items) => items.napi_lease.borrow().is_none(),
            DestroyNode::Object(fields) => fields.napi_lease.borrow().is_none(),
        })
        && graph_is_acyclic(&nodes, &edges, &internal)
    {
        if verdict_root.is_some() {
            // every part of an acyclic graph is acyclic
            remember_acyclic(nodes.keys().copied());
        }
        return;
    }
    let mut retained = HashSet::<usize, std::hash::BuildHasherDefault<PtrHasher>>::default();
    let mut pending = nodes
        .iter()
        .filter_map(|(identity, node)| {
            // Each entry in `nodes` itself owns one temporary Rc reference.
            // The root Box owns one more reference, which this destroy consumes.
            let accounted = 1
                + internal.get(identity).copied().unwrap_or_default()
                + usize::from(Some(*identity) == root_identity);
            (node.strong_count() != accounted).then_some(*identity)
        })
        .collect::<Vec<_>>();
    // A handle on an element cell does not show in its container's count.
    for node in nodes.values() {
        node.for_each_slot(|slot| {
            if slot.is_shared() {
                pending.extend(object_identity_key(slot));
            }
        });
    }
    while let Some(identity) = pending.pop() {
        if !retained.insert(identity) {
            continue;
        }
        if let Some(targets) = edges.get(&identity) {
            pending.extend(
                targets
                    .iter()
                    .filter(|target| nodes.contains_key(*target))
                    .copied(),
            );
        }
    }
    let mut detached = Vec::new();
    let mut pending_napi_release = Vec::new();
    for (identity, node) in &nodes {
        if retained.contains(identity) {
            continue;
        }
        // Detach every edge before dropping a HostLease: its release callback
        // enters the JS engine and may run user-observable code. No side-table borrow
        // or partly-cleared graph remains when the callbacks run.
        detached.extend(PROTOTYPES.with(|table| table.borrow_mut().remove(identity)));
        detached.extend(node.take_values().into_iter().map(Slot::into_value));
        pending_napi_release.extend(node.take_napi_lease());
    }
    // A HostLease release can re-enter thaw_json_destroy for another Box.
    // Drop all temporary Rc graph owners before calling any such release:
    // otherwise a nested traversal mistakes these guards for external aliases
    // and can leave a newly isolated cycle behind.
    let mut pending_host_release = Vec::new();
    let mut detached_non_host = Vec::new();
    for value in detached {
        match value {
            Value::Host(lease) => pending_host_release.push(lease),
            other => detached_non_host.push(other),
        }
    }
    drop(nodes);
    drop(detached_non_host);
    drop(pending_host_release);
    drop(extra_hosts);
    drop(pending_napi_release);
    drop(extra_leases);
}

/// Frees an owned Json Box whose root container nobody else owns, in one pass over the tree instead of a check walk
/// followed by a recursive drop. Every container met while it is the only owner of its reference is emptied
/// (children moved to a work stack) and dropped; a container that has another owner (an alias, or the far side of a
/// cycle) is only set aside. Host and N-API leases are collected and released after every node of the tree is gone,
/// as `sever_isolated_json_graph` does. What was set aside is then re-examined: a container whose last other owner
/// was a node of this tree is now unique and is freed too; whatever still has another owner goes through the same
/// analysis as before, starting from those containers (their owners inside the freed region no longer exist, so the
/// component the analysis sees is the old one minus the nodes that were certainly isolated).
fn free_unique_json_tree(root: Value) {
    let mut stack: Vec<Slot> = vec![root.into()];
    let mut hosts: Vec<Rc<HostLease>> = Vec::new();
    let mut leases: Vec<Rc<NapiLease>> = Vec::new();
    let mut shared: Vec<Slot> = Vec::new();
    loop {
        while let Some(node) = stack.pop() {
            // `node` is the only owner of its container (checked when it was pushed, and the container is not
            // reachable from anywhere else), so reading and emptying it through the raw cell cannot alias.
            match &*node {
                Value::Array(items) => {
                    leases.extend(items.napi_lease.borrow_mut().take());
                    for child in std::mem::take(unsafe { &mut *items.get() }) {
                        sort_destroy_child(child.into_value(), &mut stack, &mut shared, &mut hosts);
                    }
                }
                Value::Object(fields) => {
                    leases.extend(fields.napi_lease.borrow_mut().take());
                    for child in std::mem::take(unsafe { &mut *fields.get() }).into_values() {
                        sort_destroy_child(child.into_value(), &mut stack, &mut shared, &mut hosts);
                    }
                }
                _ => {}
            }
        }
        if shared.is_empty() {
            break;
        }
        // one reference per set-aside container; a container whose other owners were all freed above is unique now
        let mut seen = HashSet::new();
        shared.retain(|value| object_identity_key(value).is_some_and(|key| seen.insert(key)));
        let (unique, still_shared): (Vec<Slot>, Vec<Slot>) = std::mem::take(&mut shared)
            .into_iter()
            .partition(|value| match &**value {
                Value::Array(items) => Rc::strong_count(items) == 1,
                Value::Object(fields) => Rc::strong_count(fields) == 1,
                _ => false,
            });
        shared = still_shared;
        if unique.is_empty() {
            break;
        }
        stack = unique.into_iter().map(Slot::into_value).collect();
    }
    if shared.is_empty() {
        drop(hosts);
        drop(leases);
    } else {
        sever_isolated_json_graph(shared, None, None, hosts, leases);
    }
}

/// One child of an emptied container: a container with a single owner (this reference) joins the work stack, one with
/// another owner is set aside, a host lease is held for the end, anything else is dropped here.
fn sort_destroy_child(
    child: Value,
    stack: &mut Vec<Slot>,
    shared: &mut Vec<Slot>,
    hosts: &mut Vec<Rc<HostLease>>,
) {
    match child {
        Value::Host(lease) => hosts.push(lease),
        container @ (Value::Array(_) | Value::Object(_)) => {
            let unique = match &container {
                Value::Array(items) => Rc::strong_count(items) == 1,
                Value::Object(fields) => Rc::strong_count(fields) == 1,
                _ => false,
            };
            if unique {
                stack.push((container).into());
            } else {
                shared.push((container).into());
            }
        }
        _ => {}
    }
}

/// Destroys an owned Json Box.
fn release_json_box(value: *mut Value) {
    // SAFETY: a handle owns one strong reference to its cell
    let cell = unsafe { Rc::from_raw(value) };
    // Another handle or a container element still holds the cell: nothing it refers to loses an owner.
    if Rc::strong_count(&cell) > 1 {
        return;
    }
    let unique_root = match &*cell {
        Value::Array(items) => Rc::strong_count(items) == 1,
        Value::Object(fields) => Rc::strong_count(fields) == 1,
        _ => false,
    };
    // A table of prototype entries owns real Value clones, and a root with another owner may sit on a cycle through
    // itself: both keep the analysis-then-drop path.
    if !unique_root || PROTOTYPES.with(|table| !table.borrow().is_empty()) {
        release_isolated_json_cycles(&cell);
        return;
    }
    free_unique_json_tree(Rc::unwrap_or_clone(cell));
}

/// # Safety
///
/// `value` must be null or a pointer returned by this module's JSON constructors,
/// and it must not be used or destroyed again after this call.
#[no_mangle]
pub unsafe extern "C" fn thaw_json_destroy(value: *mut Value) {
    if !value.is_null() && !is_lent(value) {
        let pinned = JSON_ROOT_PINS.with(|pins| {
            let mut pins = pins.borrow_mut();
            let Some((count, requested)) = pins.get_mut(&(value as usize)) else {
                return false;
            };
            if *count == 0 {
                return false;
            }
            *requested = true;
            true
        });
        if pinned {
            return;
        }
        // Dropping the last Host/NAPI lease may invoke a reentrant release
        // callback. Destruction is cleanup: preserve the operation's prior
        // Host error and discard any error reported only by that callback.
        // A cell something else holds drops nothing, so no callback can run and the host error stays put.
        // SAFETY: a handle owns one strong reference to its cell; this peeks without taking it
        let shared =
            Rc::strong_count(&std::mem::ManuallyDrop::new(unsafe { Rc::from_raw(value) })) > 1;
        let original_host_error =
            (!shared).then(|| HOST_ERROR.with(|slot| slot.borrow_mut().take()));
        untrack_typed_decode_child(value);
        untrack_arena_owned_json_root(value);
        JSON_BOXES_DESTROYED.with(|c| c.set(c.get() + 1));
        if thaw_arena::stats_enabled() {
            if let Some(sites) = JSON_BOX_SITES
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .as_mut()
            {
                sites.remove(&(value as usize));
            }
        }
        release_json_box(value);
        if let Some(original_host_error) = original_host_error {
            HOST_ERROR.with(|slot| *slot.borrow_mut() = original_host_error);
        }
    }
}

/// Moves an owned string that generated code keeps as a language value into the arena, like every
/// other native string: nothing frees it otherwise. Temporaries use `thaw_cstring_destroy` instead.
///
/// # Safety
///
/// As for `thaw_cstring_destroy`; `value` is consumed.
#[no_mangle]
pub unsafe extern "C" fn thaw_cstring_adopt(value: *mut c_char) -> *const c_char {
    if value.is_null() {
        return value;
    }
    let copy =
        thaw_arena::arena_string(unsafe { thaw_arena::NativeStr::from_ptr(value) }.to_bytes());
    if copy.is_null() {
        return value;
    }
    if let Some(identity) = thaw_arena::native_error_alias(value as usize) {
        thaw_arena::register_native_error_alias(copy, identity);
    }
    if PLAIN_FRAMED_STRINGS.with(|set| set.borrow().contains(&(value as usize))) {
        note_plain_framed_string(copy);
    }
    unsafe { thaw_arena::destroy_string(value) };
    copy
}

/// # Safety
///
/// `value` must be null or an owned pointer returned by `CString::into_raw`
/// or `thaw_arena::owned_string`. Use `NativeStr` to read embedded NUL bytes
/// before destroying the pointer.
#[no_mangle]
pub unsafe extern "C" fn thaw_cstring_destroy(value: *mut c_char) {
    if !value.is_null() {
        unsafe { thaw_arena::destroy_string(value) };
    }
}

/// Borrows an already-owned live handle for one synchronous comparison.
/// Unlike `thaw_json_handle_id`, this must not retain or query a Host lease:
/// compiled strict equality runs outside the callback-only HOST_OPERATIONS scope.
/// A quoted user property is not a trusted handle without WRAPPER_BRANDS.
///
/// # Safety
/// `value` must point to a live JSON value and remain live through the call.
#[no_mangle]
pub unsafe extern "C" fn thaw_json_borrowed_handle_id(value: *const Value) -> u64 {
    let Some(value) = (unsafe { value.as_ref() }) else {
        return 0;
    };
    if let Value::Host(lease) = value {
        return lease.handle;
    }
    if !is_branded_wrapper(value) {
        return 0;
    }
    if object_identity_key(value).is_some_and(|identity| {
        DETACHED_HANDLE_MARKERS.with(|markers| markers.borrow().contains(&identity))
    }) {
        return 0;
    }
    let Some(fields) = value.as_object() else {
        return 0;
    };
    if fields.len() != 1 {
        return 0;
    }
    fields
        .get(b"__thaw_js_handle_id__".as_slice())
        .and_then(|v| v.as_f64())
        .filter(|handle| {
            handle.is_finite()
                && *handle > 0.0
                && handle.fract() == 0.0
                && *handle <= u64::MAX as f64
        })
        .map(|handle| handle as u64)
        .unwrap_or(0)
}

/// Returns a borrowed handle only for a live, tracked Box<Value> root.
/// The membership check uses the pointer as an integer key and does not dereference it.
///
/// # Safety
///
/// `value` may be null or any pointer value; it is dereferenced only after the
/// arena-owned-root table confirms that it names a tracked live Box<Value>.
#[no_mangle]
pub unsafe extern "C" fn thaw_json_borrowed_tracked_handle_id(value: *const Value) -> u64 {
    if arena_owned_json_root_token(value).is_none() {
        return 0;
    }
    unsafe { thaw_json_borrowed_handle_id(value) }
}

/// The live framed text (props and identity) of the Error a tracked Box<Value> root holds as a string, or
/// null. thaw-js asks for a compiled `throw` of an `any`, whose own result text is only the console form.
///
/// # Safety
///
/// As `thaw_json_borrowed_tracked_handle_id`.
#[no_mangle]
pub unsafe extern "C" fn thaw_json_borrowed_tracked_error_text(
    value: *const Value,
) -> *const c_char {
    if arena_owned_json_root_token(value).is_none() {
        return std::ptr::null();
    }
    match unsafe { value.as_ref() }.and_then(error_ref) {
        Some(error) => unsafe { thaw_error_json_text(error) },
        None => std::ptr::null(),
    }
}

/// Reads the internal dynamic-value handle marker without allocating a child JSON value.
///
/// # Safety
///
/// `value` must point to a valid JSON value.
#[no_mangle]
pub unsafe extern "C" fn thaw_json_handle_id(value: *const Value) -> u64 {
    if let Some(Value::Host(lease)) = unsafe { value.as_ref() } {
        // The compiled JsValue callback parameter has its own end-of-call
        // release; give it an independent reference from the Json lease.
        let handle = HOST_OPERATIONS
            .with(|slot| slot.get())
            .filter(|ops| without_typed_decode_scope(|| (ops.retain)(lease.handle)) != 0)
            .map(|_| lease.handle)
            .unwrap_or(0);
        if handle != 0 {
            TYPED_DECODE_SCOPES.with(|scopes| {
                if let Some(scope) = scopes.borrow_mut().last_mut().and_then(Option::as_mut) {
                    scope.handles.push(handle);
                }
            });
        }
        return handle;
    }
    unsafe { value.as_ref() }
        .filter(|value| is_branded_wrapper(value))
        .and_then(|v| v.as_object())
        .filter(|fields| fields.len() == 1)
        .and_then(|fields| fields.get(b"__thaw_js_handle_id__".as_slice()))
        .and_then(|v| v.as_f64())
        .filter(|handle| handle.is_finite() && *handle > 0.0 && handle.fract() == 0.0)
        .map(|handle| handle as u64)
        .unwrap_or(0)
}

// Cycle-preserving transport for the function-replacer path. The envelope is
// private to the bridge: user property names are kept as pairs, never treated
// as control fields, and node indices refer only to this envelope's table.
#[no_mangle]
pub extern "C" fn thaw_json_brand_wrapper(value: *mut Value) -> *mut Value {
    if let Some(identity) = unsafe { value.as_ref() }.and_then(object_identity_key) {
        WRAPPER_BRANDS.with(|brands| {
            brands.borrow_mut().insert(identity);
        });
    }
    value
}

/// Brands a callback's top-level `Json` argument only when it is exactly the handle placeholder
/// the callback wrapper substitutes for a JS function, so a function stays callable through a
/// `Json` parameter. A host-framed Error string is revived into an Error value, as a `Str`
/// parameter already is. Any other value is returned unbranded.
#[no_mangle]
pub extern "C" fn thaw_json_brand_handle_placeholder(value: *mut Value) -> *mut Value {
    if let Some(Value::String(text)) = unsafe { value.as_ref() } {
        if is_error_frame_text(text.as_bytes()) {
            return leak(revive_framed_errors(Value::String(text.clone())));
        }
    }
    let is_placeholder = unsafe { value.as_ref() }
        .and_then(|v| v.as_object())
        .filter(|fields| fields.len() == 1)
        .and_then(|fields| fields.get(b"__thaw_js_handle_id__".as_slice()))
        .and_then(|v| v.as_f64())
        .is_some_and(|handle| handle.is_finite() && handle > 0.0 && handle.fract() == 0.0);
    if is_placeholder {
        thaw_json_brand_wrapper(value)
    } else {
        value
    }
}

type NativeDateTwin = (std::rc::Weak<SharedValue<Fields>>, thaw_arena::ArenaRoot);

thread_local! {
    /// Native Date record address -> its live Json twin. The ArenaRoot keeps the
    /// record (and so its address) alive for as long as the twin can be found.
    static NATIVE_DATE_TWINS: RefCell<HashMap<usize, NativeDateTwin>> =
        RefCell::new(HashMap::new());
}

/// Gives one native Date record one Json twin: when `json` is a fresh
/// conversion of a record that already has a live twin, `json` becomes that
/// twin (timestamp refreshed), otherwise it is remembered as the record's twin.
///
/// # Safety
/// `native` is the Date record `json` was just converted from; `json` is a
/// valid `Value`.
#[no_mangle]
pub unsafe extern "C" fn thaw_json_adopt_native_date(
    native: *const std::ffi::c_void,
    json: *mut Value,
    trusted: bool,
) {
    let Some(slot) = (unsafe { json.as_mut() }) else {
        return;
    };
    let Value::Object(fresh) = slot else { return };
    if !trusted || native.is_null() {
        return;
    }
    let key = native as usize;
    let fresh = fresh.clone();
    NATIVE_DATE_TWINS.with(|twins| {
        let mut twins = twins.borrow_mut();
        if let Some(twin) = twins.get(&key).and_then(|(weak, _)| weak.upgrade()) {
            if let Some(timestamp) = unsafe { &*fresh.get() }
                .get(b"timestamp".as_slice())
                .cloned()
            {
                unsafe { &mut *twin.get() }.insert(b"timestamp".to_vec(), timestamp);
            }
            *slot = Value::Object(twin);
            return;
        }
        twins.retain(|_, (weak, _)| weak.strong_count() > 0);
        twins.insert(
            key,
            (Rc::downgrade(&fresh), thaw_arena::ArenaRoot::new(key)),
        );
    });
}

#[no_mangle]
pub extern "C" fn thaw_json_brand_wrapper_if(
    value: *mut Value,
    trusted_origin: bool,
) -> *mut Value {
    if trusted_origin {
        thaw_json_brand_wrapper(value)
    } else {
        value
    }
}

fn is_branded_wrapper(value: &Value) -> bool {
    object_identity_key(value).is_some_and(|identity| {
        WRAPPER_BRANDS.with(|brands| {
            let brands = brands.borrow();
            !brands.is_empty() && brands.contains(&identity)
        })
    })
}

/// The bytes of a branded Buffer wrapper (`{"type":"Buffer","data":[...]}`), or `None` for
/// any other value. A plain object with the same shape is not a Buffer (Node prints it as
/// `[object Object]`), so the brand is required.
fn branded_buffer_bytes(value: &Value) -> Option<Vec<u8>> {
    if !is_branded_wrapper(value) || buffer_shape_legacy(value as *const Value) != 1 {
        return None;
    }
    let items = value
        .as_object()
        .and_then(|fields| fields.get(b"data".as_slice()))
        .and_then(|v| v.as_array())?;
    Some(
        items
            .iter()
            .map(|item| item.as_f64().unwrap_or(0.0) as u8)
            .collect(),
    )
}

fn is_graph_plain_object(value: &Value) -> bool {
    object_identity_key(value).is_some_and(|identity| {
        GRAPH_PLAIN_OBJECTS.with(|objects| objects.borrow().contains(&identity))
    })
}

fn mark_graph_plain_object(value: &Value) {
    if let Some(identity) = object_identity_key(value) {
        GRAPH_PLAIN_OBJECTS.with(|objects| {
            objects.borrow_mut().insert(identity);
        });
    }
}

fn brand_internal_value(value: Value) -> Value {
    if let Some(identity) = object_identity_key(&value) {
        WRAPPER_BRANDS.with(|brands| {
            brands.borrow_mut().insert(identity);
        });
    }
    value
}

fn write_graph_token(
    value: &Value,
    out: &mut Vec<u8>,
    ids: &mut HashMap<usize, usize>,
    nodes: &mut Vec<Slot>,
) {
    // A native byte view crosses by reference: one `x` node per view record (thaw-js aliases the store). A message to
    // another thread copies it instead (`thaw_worker_encode`): the store belongs to this thread's arena.
    // A `SharedArrayBuffer` crosses to another thread as the id of its refcounted store (no copy): one node per record.
    if let (Value::Bytes(bytes), true) = (value, GRAPH_COPY_BYTES.with(Cell::get)) {
        if (bytes.typed != 0 || bytes.kind() == 1)
            && unsafe { thaw_bytes_console_info(bytes.record, 7.0) } != 0.0
        {
            let index = *ids.entry(bytes.record as usize).or_insert_with(|| {
                nodes.push((value.clone()).into());
                nodes.len() - 1
            });
            out.extend_from_slice(format!("{{\"r\":{index}}}").as_bytes());
            return;
        }
    }
    if let (Value::Bytes(bytes), false) = (value, GRAPH_COPY_BYTES.with(Cell::get)) {
        let key = bytes.record as usize;
        let index = *ids.entry(key).or_insert_with(|| {
            nodes.push((value.clone()).into());
            nodes.len() - 1
        });
        out.extend_from_slice(format!("{{\"r\":{index}}}").as_bytes());
        return;
    }
    if let Some(wrapper) = bytes_wrapper(value) {
        // An ArrayBuffer / DataView / Uint8Array carries its kind in the wrapper's `type` (the graph
        // `b` node then adds `"k"`); the bytes are a copy, thaw-js has its own store.
        if let Value::Bytes(bytes) = value {
            if let Some(kind) = [
                None,
                Some("ArrayBuffer"),
                Some("DataView"),
                Some("Uint8Array"),
            ][usize::from(bytes.kind().min(3))]
            {
                let mut fields = wrapper.as_object().unwrap().clone();
                fields.insert(b"type".to_vec(), (Value::String(kind.into())).into());
                return write_graph_token(
                    &brand_internal_value(Value::shared_object(fields)),
                    out,
                    ids,
                    nodes,
                );
            }
        }
        return write_graph_token(&wrapper, out, ids, nodes);
    }
    if value
        .as_f64()
        .is_some_and(|number| number.to_bits() == (-0.0f64).to_bits())
    {
        out.extend_from_slice(b"{\"nf\":\"-0\"}");
    } else if is_branded_wrapper(value) && is_napi_undefined(value) {
        out.extend_from_slice(b"{\"u\":1}");
    } else if let Some(number) = non_finite_number(value) {
        out.extend_from_slice(b"{\"nf\":");
        write_json_string(non_finite_display(number).as_bytes(), out);
        out.push(b'}');
    } else if let Value::BigInt(decimal) = value {
        out.extend_from_slice(b"{\"bi\":");
        write_json_string(decimal.as_bytes(), out);
        out.push(b'}');
    } else if let Some(identity) = object_identity_key(value) {
        let index = *ids.entry(identity).or_insert_with(|| {
            let index = nodes.len();
            nodes.push((value.clone()).into());
            index
        });
        out.extend_from_slice(format!("{{\"r\":{index}}}").as_bytes());
    } else {
        out.extend_from_slice(b"{\"v\":");
        // An Error held as a string is a copy made before later props (`e.code = ...`): send its live text.
        match error_ref(value) {
            Some(error) => {
                let live = unsafe { CStr::from_ptr(thaw_error_json_text(error)) }.to_bytes();
                write_json_string(live, out);
            }
            None => write_json_value(value, out, None, 0),
        }
        out.push(b'}');
    }
}

/// `THAW_JS_TRACE_WIRE` is read once; off, a trace point costs one load.
fn trace_wire() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| std::env::var_os("THAW_JS_TRACE_WIRE").is_some())
}

thread_local! {
    /// Set while encoding a message for another thread: byte views are copied into the wire, not aliased.
    static GRAPH_COPY_BYTES: Cell<bool> = const { Cell::new(false) };
}

/// `thaw_json_graph_encode` for a message that another thread decodes (`worker.postMessage`).
#[no_mangle]
pub extern "C" fn thaw_worker_encode(value: *const Value) -> *const c_char {
    GRAPH_COPY_BYTES.with(|flag| flag.set(true));
    let mut text = thaw_json_graph_encode(value);
    // A live JS-engine value cannot cross to another thread as a handle: copy it deeply (host query 60) and re-encode.
    if !value.is_null() && !text.is_null() && to_str(text).contains("\"hdl\"") {
        let wire = match unsafe { &*value } {
            Value::Host(lease) => host_query_handle(lease.handle, 60),
            _ => None,
        };
        if let Some(wire) = wire {
            if trace_wire() {
                eprintln!("worker_encode: copied wire {wire}");
            }
            if let Ok(wire) = CString::new(wire) {
                text = thaw_json_graph_encode(thaw_json_graph_decode(wire.as_ptr()));
            }
        }
    }
    GRAPH_COPY_BYTES.with(|flag| flag.set(false));
    if trace_wire() && !text.is_null() {
        eprintln!("worker_encode: {}", to_str(text));
    }
    text
}

#[no_mangle]
pub extern "C" fn thaw_json_graph_encode(value: *const Value) -> *const c_char {
    begin_stringify();
    let Some(value) = (unsafe { value.as_ref() }) else {
        let wire = CString::new("{\"root\":{\"v\":null},\"nodes\":[]}")
            .unwrap()
            .into_raw();
        if !unsafe { thaw_arena::register_owned_graph_wire(wire) } {
            unsafe { thaw_arena::destroy_string(wire) };
            return std::ptr::null();
        }
        return wire;
    };
    let mut ids = HashMap::new();
    let mut nodes = Vec::new();
    let mut output_leases = Vec::new();
    let mut napi_output_leases = Vec::new();
    let mut lease_error = false;
    let mut out = Vec::with_capacity(256);
    out.extend_from_slice(b"{\"root\":");
    write_graph_token(value, &mut out, &mut ids, &mut nodes);
    out.extend_from_slice(b",\"nodes\":[");
    let mut index = 0;
    while index < nodes.len() {
        if index != 0 {
            out.push(b',');
        }
        let node: Value = (*nodes[index]).clone();
        if let Value::Bytes(bytes) = &node {
            if GRAPH_COPY_BYTES.with(Cell::get) {
                // Retained here, released by whichever thread decodes the node (`{"sab":id}`).
                let id = unsafe { thaw_sab_share(bytes.record) };
                if bytes.typed != 0 {
                    // A typed view over the shared store: the receiver builds its own view over the same bytes.
                    let offset = unsafe { thaw_bytes_byte_offset(bytes.record) };
                    out.extend_from_slice(
                        format!(
                            "{{\"sab\":{id},\"o\":{offset},\"l\":{},\"t\":{}}}",
                            bytes.len(),
                            bytes.typed
                        )
                        .as_bytes(),
                    );
                } else {
                    out.extend_from_slice(format!("{{\"sab\":{id}}}").as_bytes());
                }
                index += 1;
                continue;
            }
            write_bytes_node(bytes, &mut out);
            index += 1;
            continue;
        }
        if is_branded_wrapper(&node) {
            if let Some(handle) = node
                .as_object()
                .filter(|fields| fields.len() == 1)
                .and_then(|fields| fields.get(b"__thaw_js_handle_id__".as_slice()))
                .and_then(|v| v.as_f64())
                .filter(|handle| handle.is_finite() && *handle > 0.0 && handle.fract() == 0.0)
            {
                let handle = handle as u64;
                if HOST_OPERATIONS
                    .with(|slot| slot.get())
                    .is_some_and(|ops| without_typed_decode_scope(|| (ops.retain)(handle)) != 0)
                {
                    output_leases.push(handle);
                    out.extend_from_slice(format!("{{\"hdl\":{handle}}}").as_bytes());
                } else {
                    if trace_wire() {
                        eprintln!("graph_encode: lease retain failed handle={handle}");
                    }
                    lease_error = true;
                }
                index += 1;
                continue;
            }
        }
        if let Value::Object(fields) = &node {
            // The retain callback can re-enter graph destruction. Drop the
            // RefCell borrow before crossing that boundary.
            let napi_lease = fields.napi_lease.borrow().clone();
            if let Some(lease) = napi_lease.as_ref() {
                if let Some(reference) = NAPI_HANDLE_OPERATIONS
                    .with(|slot| slot.get())
                    .map(|ops| without_typed_decode_scope(|| (ops.retain)(lease.handle)))
                    .filter(|reference| *reference != 0)
                {
                    napi_output_leases.push(reference);
                    out.extend_from_slice(format!("{{\"nh\":\"{}\"}}", lease.handle).as_bytes());
                } else {
                    if trace_wire() {
                        eprintln!(
                            "graph_encode: napi lease retain failed handle={}",
                            lease.handle
                        );
                    }
                    lease_error = true;
                }
                index += 1;
                continue;
            }
        }
        if is_branded_wrapper(&node) {
            if let Some(fields) = node.as_object().filter(|fields| fields.len() == 2) {
                if fields.get(b"type".as_slice()).and_then(|v| v.as_str()) == Some("Buffer") {
                    if let Some(bytes) = fields
                        .get(b"data".as_slice())
                        .and_then(|v| v.as_array())
                        .filter(|bytes| {
                            bytes.iter().all(|byte| {
                                byte.as_f64().is_some_and(|number| {
                                    (0.0..=255.0).contains(&number) && number.fract() == 0.0
                                })
                            })
                        })
                    {
                        out.extend_from_slice(b"{\"b\":[");
                        for (slot, byte) in bytes.iter().enumerate() {
                            if slot != 0 {
                                out.push(b',');
                            }
                            out.extend_from_slice(byte.as_f64().unwrap().to_string().as_bytes());
                        }
                        out.extend_from_slice(b"]}");
                        index += 1;
                        continue;
                    }
                }
            }
        }
        if is_branded_wrapper(&node) && date_iso_string(&node).is_some() {
            out.extend_from_slice(b"{\"d\":");
            let timestamp = thaw_json_date_timestamp(&node as *const Value);
            if timestamp.is_finite() {
                out.extend_from_slice(timestamp.to_string().as_bytes());
            } else {
                out.extend_from_slice(b"null");
            }
            out.push(b'}');
            index += 1;
            continue;
        }
        match &node {
            Value::Host(lease) => {
                if HOST_OPERATIONS.with(|slot| slot.get()).is_some_and(|ops| {
                    without_typed_decode_scope(|| (ops.retain)(lease.handle)) != 0
                }) {
                    output_leases.push(lease.handle);
                    out.extend_from_slice(format!("{{\"hdl\":{}}}", lease.handle).as_bytes());
                } else {
                    if trace_wire() {
                        eprintln!(
                            "graph_encode: host lease retain failed handle={}",
                            lease.handle
                        );
                    }
                    lease_error = true;
                }
            }
            Value::Array(items) => {
                out.extend_from_slice(b"{\"a\":[");
                let items_ref = shared_array_ref(items);
                for (slot, item) in items_ref.iter().enumerate() {
                    if slot != 0 {
                        out.push(b',');
                    }
                    if array_has_index(items, slot) {
                        write_graph_token(item, &mut out, &mut ids, &mut nodes);
                    } else {
                        out.extend_from_slice(b"{\"h\":1}");
                    }
                }
                out.extend_from_slice(b"]}");
            }
            Value::Object(fields) => {
                let fields_ref = shared_object_ref(fields);
                // A branded Buffer wrapper (`{type:'Buffer', data:[..]}`) stays a Buffer for the receiver: its
                // bytes cross as a `b` node, as a native byte array does.
                let bytes_kind = fields_ref
                    .get(b"type".as_slice())
                    .and_then(|v| v.as_str())
                    .filter(|kind| matches!(*kind, "ArrayBuffer" | "DataView" | "Uint8Array"));
                if is_branded_wrapper(&node)
                    && (bytes_kind.is_some() || buffer_shape_legacy(&node as *const Value) == 1)
                {
                    if let Some(Value::Array(data)) =
                        fields_ref.get(b"data".as_slice()).map(|v| &**v)
                    {
                        let data = shared_array_ref(data);
                        if data.iter().all(|byte| matches!(&**byte, Value::Number(_))) {
                            out.extend_from_slice(b"{\"b\":[");
                            for (slot, byte) in data.iter().enumerate() {
                                if slot != 0 {
                                    out.push(b',');
                                }
                                write_json_value(byte, &mut out, None, 0);
                            }
                            match bytes_kind {
                                Some(kind) => out
                                    .extend_from_slice(format!("],\"k\":\"{kind}\"}}").as_bytes()),
                                None => out.extend_from_slice(b"]}"),
                            }
                            index += 1;
                            continue;
                        }
                    }
                }
                if is_branded_wrapper(&node) && fields_ref.len() == 1 {
                    if let Some(Value::Array(_)) = fields_ref
                        .get(b"__thaw_map_entries__".as_slice())
                        .map(|v| &**v)
                    {
                        out.extend_from_slice(b"{\"m\":");
                        write_graph_token(
                            fields_ref.get(b"__thaw_map_entries__".as_slice()).unwrap(),
                            &mut out,
                            &mut ids,
                            &mut nodes,
                        );
                        out.push(b'}');
                        index += 1;
                        continue;
                    }
                    if let Some(Value::Array(_)) = fields_ref
                        .get(b"__thaw_set_values__".as_slice())
                        .map(|v| &**v)
                    {
                        out.extend_from_slice(b"{\"s\":");
                        write_graph_token(
                            fields_ref.get(b"__thaw_set_values__".as_slice()).unwrap(),
                            &mut out,
                            &mut ids,
                            &mut nodes,
                        );
                        out.push(b'}');
                        index += 1;
                        continue;
                    }
                    if let Some(Value::Object(pattern)) =
                        fields_ref.get(b"__thaw_regexp__".as_slice()).map(|v| &**v)
                    {
                        let pattern = shared_object_ref(pattern);
                        if let Some(source @ (Value::String(_) | Value::Wtf8(_))) =
                            pattern.get(b"source".as_slice()).map(|v| &**v)
                        {
                            out.extend_from_slice(b"{\"re\":[");
                            write_json_value(source, &mut out, None, 0);
                            out.push(b',');
                            if let Some(flags @ (Value::String(_) | Value::Wtf8(_))) =
                                pattern.get(b"flags".as_slice()).map(|v| &**v)
                            {
                                write_json_value(flags, &mut out, None, 0);
                            } else {
                                out.extend_from_slice(b"\"\"");
                            }
                            out.push(b',');
                            match pattern.get(b"lastIndex".as_slice()).map(|v| &**v) {
                                Some(number @ Value::Number(_)) => {
                                    write_json_value(number, &mut out, None, 0)
                                }
                                Some(value) if non_finite_number(value).is_some() => {
                                    write_json_string(
                                        non_finite_display(non_finite_number(value).unwrap())
                                            .as_bytes(),
                                        &mut out,
                                    );
                                }
                                _ => out.push(b'0'),
                            }
                            out.extend_from_slice(b"]}");
                            index += 1;
                            continue;
                        }
                    }
                }
                out.extend_from_slice(b"{\"o\":[");
                for (slot, (key, item)) in
                    ordered_object_fields_shared(fields).into_iter().enumerate()
                {
                    if slot != 0 {
                        out.push(b',');
                    }
                    out.push(b'[');
                    write_json_string(key, &mut out);
                    out.push(b',');
                    write_graph_token(item, &mut out, &mut ids, &mut nodes);
                    out.push(b']');
                }
                out.extend_from_slice(b"]}");
            }
            _ => unreachable!("graph node is not an object or array"),
        }
        index += 1;
    }
    // A host property/metadata query can fail after earlier live nodes were
    // retained. No decoder receives this wire on that path, so release those
    // provisional transfers here; the caller still consumes HOST_ERROR.
    let host_failed = HOST_ERROR.with(|slot| slot.borrow().is_some());
    if lease_error || host_failed {
        if let Some(ops) = HOST_OPERATIONS.with(|slot| slot.get()) {
            for handle in output_leases {
                without_typed_decode_scope(|| (ops.release)(handle));
            }
        }
        if let Some(ops) = NAPI_HANDLE_OPERATIONS.with(|slot| slot.get()) {
            for reference in napi_output_leases {
                without_typed_decode_scope(|| (ops.release)(reference));
            }
        }
        if lease_error {
            set_host_error("\u{1}TypeError\u{1}Unable to retain host JSON value".into());
            return CString::new("\u{2}TypeError:Unable to retain host JSON value")
                .unwrap()
                .into_raw();
        }
        return CString::new("").unwrap().into_raw();
    }
    out.extend_from_slice(b"],\"leases\":[");
    for (index, handle) in output_leases.iter().enumerate() {
        if index != 0 {
            out.push(b',');
        }
        out.extend_from_slice(handle.to_string().as_bytes());
    }
    out.extend_from_slice(b"],\"napiLeases\":[");
    for (index, reference) in napi_output_leases.iter().enumerate() {
        if index != 0 {
            out.push(b',');
        }
        write_json_string(reference.to_string().as_bytes(), &mut out);
    }
    out.push(b']');
    let origins: Vec<u64> = nodes.iter().map(|node| graph_origin_serial(node)).collect();
    if origins.iter().any(|serial| *serial != 0) {
        out.extend_from_slice(b",\"origins\":[");
        for (index, serial) in origins.iter().enumerate() {
            if index != 0 {
                out.push(b',');
            }
            out.extend_from_slice(serial.to_string().as_bytes());
        }
        out.push(b']');
    }
    out.push(b'}');
    let wire = CString::new(out)
        .expect("JSON graph envelope contains no raw NUL")
        .into_raw();
    if !unsafe { thaw_arena::register_owned_graph_wire(wire) } {
        if let Some(ops) = HOST_OPERATIONS.with(|slot| slot.get()) {
            for handle in output_leases {
                without_typed_decode_scope(|| (ops.release)(handle));
            }
        }
        if let Some(ops) = NAPI_HANDLE_OPERATIONS.with(|slot| slot.get()) {
            for reference in napi_output_leases {
                without_typed_decode_scope(|| (ops.release)(reference));
            }
        }
        unsafe { thaw_arena::destroy_string(wire) };
        set_host_error("\u{1}TypeError\u{1}Unable to transfer JSON graph".into());
        return std::ptr::null();
    }
    wire
}

fn graph_field<'a>(value: &'a Value, key: &[u8]) -> Option<&'a Value> {
    value.as_object()?.get(key).map(|v| &**v)
}

fn napi_wire_lease_tokens(graph: &Value) -> Vec<u64> {
    graph_field(graph, b"napiLeases")
        .and_then(|v| v.as_array())
        .map(|tokens| {
            tokens
                .iter()
                .filter_map(|v| v.as_str())
                .filter_map(|token| token.parse::<u64>().ok())
                .filter(|token| *token != 0)
                .collect()
        })
        .unwrap_or_default()
}

/// The wire text as a `Value` owned by the caller (`None` when it does not parse).
fn parse_wire_tree(bytes: &[u8]) -> Option<Value> {
    note_parsed_bytes(bytes);
    let value = JsonParser::new(bytes).parse()?;
    if bytes
        .windows(NULL_PROTO_WIRE_KEY.len())
        .any(|window| window == NULL_PROTO_WIRE_KEY)
    {
        adopt_null_protos(&value);
    }
    Some(value)
}

fn parse_graph_grant_snapshot(bytes: &[u8]) -> *mut Value {
    let source = thaw_arena::owned_string(bytes);
    let graph = thaw_json_parse(source);
    unsafe { thaw_arena::destroy_string(source) };
    graph
}

fn graph_token_value(token: &Value, nodes: &[Value]) -> Option<Value> {
    let fields = token.as_object()?;
    // `{ u: 1, fn: name }`: a function in a compiled result, which is JSON data (undefined).
    if fields.len() == 2 && fields.get(b"u".as_slice()).and_then(|v| v.as_f64()) == Some(1.0) {
        return Some(function_sentinel_value(&format!(
            "f{}",
            fields.get(b"fn".as_slice())?.as_str()?
        )));
    }
    if fields.len() != 1 {
        return None;
    }
    if let Some(index) = fields.get(b"r".as_slice()).and_then(|v| v.as_f64()) {
        if index < 0.0 || index.fract() != 0.0 {
            return None;
        }
        return nodes.get(index as usize).cloned();
    }
    if let Some(decimal) = fields.get(b"bi".as_slice()).and_then(|v| v.as_str()) {
        return canonical_bigint_decimal(decimal).then(|| Value::BigInt(decimal.to_string()));
    }
    if let Some(value) = fields.get(b"v".as_slice()) {
        return matches!(
            &**value,
            Value::Null | Value::Bool(_) | Value::Number(_) | Value::String(_) | Value::Wtf8(_)
        )
        .then(|| (**value).clone());
    }
    if fields.get(b"u".as_slice()).and_then(|v| v.as_f64()) == Some(1.0) {
        return Some(napi_undefined_value());
    }
    let non_finite = fields.get(b"nf".as_slice())?.as_str()?;
    let number = match non_finite {
        "-0" => return Some(number_value(-0.0)),
        "NaN" => f64::NAN,
        "Infinity" => f64::INFINITY,
        "-Infinity" => f64::NEG_INFINITY,
        _ => return None,
    };
    Some(napi_non_finite_value(number))
}

fn clear_unreachable_graph_nodes(nodes: &[Value], root: Option<&Value>) {
    let indices = nodes
        .iter()
        .enumerate()
        .filter_map(|(index, node)| object_identity_key(node).map(|identity| (identity, index)))
        .collect::<HashMap<_, _>>();
    let mut reachable = HashSet::new();
    let mut visited = HashSet::new();
    let mut pending = root.cloned().into_iter().collect::<Vec<_>>();
    while let Some(value) = pending.pop() {
        let Some(identity) = object_identity_key(&value) else {
            continue;
        };
        if !visited.insert(identity) {
            continue;
        }
        if let Some(index) = indices.get(&identity) {
            reachable.insert(*index);
        }
        match &value {
            Value::Array(items) => {
                pending.extend(shared_array_ref(items).iter().map(|slot| (**slot).clone()))
            }
            Value::Object(fields) => pending.extend(
                shared_object_ref(fields)
                    .values()
                    .map(|slot| (**slot).clone()),
            ),
            _ => {}
        }
    }
    // These nodes were allocated only for this decode. On failure none
    // escaped; on success only nodes unreachable from the returned root
    // are cleared, so a returned alias keeps every edge it can observe.
    for (index, node) in nodes.iter().enumerate() {
        if reachable.contains(&index) {
            continue;
        }
        match node {
            Value::Array(items) => shared_array_ref_mut(items).clear(),
            Value::Object(fields) => shared_object_ref_mut(fields).clear(),
            _ => {}
        }
    }
}

fn decode_graph_value(graph: &Value) -> Option<Value> {
    let descriptions = graph_field(graph, b"nodes")?.as_array()?;
    let mut nodes = Vec::with_capacity(descriptions.len());
    for description in descriptions {
        let fields = description.as_object()?;
        // An array node may carry its own property descriptors (`p`): the JS encoder
        // lists every index and `length`. A native array stores only the elements, so
        // those standard entries are redundant; any other own property cannot be kept.
        let array_with_properties = fields.len() == 2
            && fields.get(b"a".as_slice()).is_some_and(|v| v.is_array())
            && fields
                .get(b"p".as_slice())
                .and_then(|v| v.as_array())
                .is_some_and(|properties| {
                    properties.iter().all(|entry| {
                        let Some([key, _, _]) = entry.as_array().map(Vec::as_slice) else {
                            return false;
                        };
                        match &**key {
                            Value::String(text) => {
                                text.as_str() == "length"
                                    || text
                                        .parse::<usize>()
                                        .is_ok_and(|index| index.to_string() == text.as_str())
                            }
                            _ => false,
                        }
                    })
                });
        // A byte node may also name its kind (`"k"`).
        let bytes_with_kind = fields.len() == 2
            && fields.get(b"b".as_slice()).is_some_and(|v| v.is_array())
            && fields
                .get(b"k".as_slice())
                .is_some_and(|kind| kind.as_str().is_some());
        if fields.len() != 1 && !array_with_properties && !bytes_with_kind {
            return None;
        }
        let node = if let Some(items) = fields.get(b"a".as_slice()).and_then(|v| v.as_array()) {
            Value::shared_array(Vec::with_capacity(items.len()))
        } else if let Some(entries) = fields.get(b"o".as_slice()).and_then(|v| v.as_array()) {
            let plain = Value::shared_object(Fields::with_capacity(entries.len()));
            mark_graph_plain_object(&plain);
            plain
        } else if let Some(timestamp) = fields.get(b"d".as_slice()) {
            if !timestamp.is_null() && timestamp.as_f64().is_none() {
                return None;
            }
            let timestamp = if timestamp.is_null() {
                napi_non_finite_value(f64::NAN)
            } else {
                (**timestamp).clone()
            };
            brand_internal_value(Value::shared_object(Fields::from([(
                b"timestamp".to_vec(),
                timestamp,
            )])))
        } else if let Some(id) = fields.get(b"sab".as_slice()).and_then(|v| v.as_f64()) {
            let record = unsafe { thaw_sab_from_id(id) };
            if record.is_null() {
                return None;
            }
            let number = |name: &[u8]| fields.get(name).and_then(|v| v.as_f64());
            let (record, typed) = match (number(b"t"), number(b"o"), number(b"l")) {
                (Some(kind), Some(offset), Some(length)) => {
                    let view = unsafe { thaw_typed_view(record, offset, length, kind) };
                    if view.is_null() {
                        return None;
                    }
                    (view, kind as u8)
                }
                _ => (record, 0),
            };
            Value::Bytes(Rc::new(BytesRef {
                record,
                _root: thaw_arena::ArenaRoot::new(record as usize),
                typed,
            }))
        } else if let Some(node) = fields.get(b"xj".as_slice()).and_then(|v| v.as_object()) {
            external_bytes_value(node)?
        } else if let Some(bytes) = fields.get(b"b".as_slice()).and_then(|v| v.as_array()) {
            if !bytes.iter().all(|byte| {
                byte.as_f64()
                    .is_some_and(|number| (0.0..=255.0).contains(&number) && number.fract() == 0.0)
            }) {
                return None;
            }
            // A thaw-js byte result that cannot be viewed in place crosses as a copy: a native Buffer of its own.
            native_bytes_of_kind(
                &bytes
                    .iter()
                    .filter_map(|byte| byte.as_f64().map(|n| n as u8))
                    .collect::<Vec<_>>(),
                fields.get(b"k".as_slice()).and_then(|v| v.as_str()),
            )?
        } else if let Some(handle) = fields.get(b"nh".as_slice()).and_then(|v| v.as_str()) {
            let handle = handle.parse::<u64>().ok()?;
            if handle == 0 {
                return None;
            }
            let ops = NAPI_HANDLE_OPERATIONS.with(|slot| slot.get())?;
            let reference = without_typed_decode_scope(|| (ops.retain)(handle));
            if reference == 0 {
                return None;
            }
            let lease = Rc::new(NapiLease {
                handle,
                reference,
                release: ops.release,
            });
            brand_internal_value(Value::shared_object_with_lease(
                Fields::from([(
                    b"__thaw_napi_handle__".to_vec(),
                    Value::String(handle.to_string().into()),
                )]),
                Some(lease),
            ))
        } else if let Some(handle) = fields
            .get(b"hdl".as_slice())
            .or_else(|| fields.get(b"hdo".as_slice()))
            .and_then(|v| v.as_f64())
        {
            if !handle.is_finite() || handle <= 0.0 || handle.fract() != 0.0 {
                return None;
            }
            if HOST_OPERATIONS.with(|slot| slot.get()).is_some() {
                host_value_from_borrowed_handle_kind(
                    handle as u64,
                    fields.contains_key(b"hdo".as_slice()),
                )?
            } else {
                let marker = Value::shared_object(Fields::from([(
                    b"__thaw_js_handle_id__".to_vec(),
                    Value::Number(serde_json::Number::from_f64(handle)?),
                )]));
                if let Some(identity) = object_identity_key(&marker) {
                    DETACHED_HANDLE_MARKERS.with(|markers| {
                        markers.borrow_mut().insert(identity);
                    });
                }
                marker
            }
        } else if fields.contains_key(b"m".as_slice())
            || fields.contains_key(b"s".as_slice())
            || fields.contains_key(b"re".as_slice())
        {
            Value::shared_object(Fields::new())
        } else {
            return None;
        };
        nodes.push(node);
    }
    let decoded = (|| -> Option<Value> {
        for (description, node) in descriptions.iter().zip(&nodes) {
            if let Some(items) = graph_field(description, b"a").and_then(|v| v.as_array()) {
                let Value::Array(array) = node else {
                    return None;
                };
                let mut holes = Vec::new();
                for (slot, item) in items.iter().enumerate() {
                    if item.as_object().is_some_and(|fields| fields.len() == 1)
                        && graph_field(item, b"h").and_then(|v| v.as_f64()) == Some(1.0)
                    {
                        shared_array_ref_mut(array).push((Value::Null).into());
                        holes.push(slot);
                    } else {
                        shared_array_ref_mut(array).push((graph_token_value(item, &nodes)?).into());
                    }
                }
                mark_array_holes(array, holes);
            } else if let Some(entries) = graph_field(description, b"o").and_then(|v| v.as_array())
            {
                let Value::Object(object) = node else {
                    return None;
                };
                for entry in entries {
                    // The JS encoder appends the property's attribute flags as a third element.
                    let (key, token) = match entry.as_array()?.as_slice() {
                        [key, token] | [key, token, _] => (key, token),
                        _ => return None,
                    };
                    let bytes = match &**key {
                        Value::String(text) => text.as_bytes(),
                        Value::Wtf8(bytes) => bytes,
                        _ => return None,
                    };
                    if bytes == NULL_PROTO_WIRE_KEY {
                        if let Some(identity) = object_identity_key(node) {
                            PROTOTYPES
                                .with(|table| table.borrow_mut().insert(identity, Value::Null));
                        }
                        continue;
                    }
                    shared_object_ref_mut(object).insert(
                        canonical_key(bytes),
                        (graph_token_value(token, &nodes)?).into(),
                    );
                }
            }
        }
        for (description, node) in descriptions.iter().zip(&nodes) {
            let Value::Object(object) = node else {
                continue;
            };
            if let Some(token) = graph_field(description, b"m") {
                let entries = graph_token_value(token, &nodes)?;
                if !entries.is_array() {
                    return None;
                }
                shared_object_ref_mut(object)
                    .insert(b"__thaw_map_entries__".to_vec(), (entries).into());
            } else if let Some(token) = graph_field(description, b"s") {
                let values = graph_token_value(token, &nodes)?;
                if !values.is_array() {
                    return None;
                }
                shared_object_ref_mut(object)
                    .insert(b"__thaw_set_values__".to_vec(), (values).into());
            } else if let Some(parts) = graph_field(description, b"re").and_then(|v| v.as_array()) {
                let [source, flags, last_index] = parts.as_slice() else {
                    return None;
                };
                if !matches!(&**source, Value::String(_) | Value::Wtf8(_))
                    || !matches!(&**flags, Value::String(_) | Value::Wtf8(_))
                {
                    return None;
                }
                let last_index = match &**last_index {
                    Value::Number(_) => (**last_index).clone(),
                    Value::String(text) => match text.as_str() {
                        "NaN" => number_value(f64::NAN),
                        "Infinity" => number_value(f64::INFINITY),
                        "-Infinity" => number_value(f64::NEG_INFINITY),
                        _ => return None,
                    },
                    _ => return None,
                };
                let mut inner = Fields::new();
                inner.insert(b"source".to_vec(), source.clone());
                inner.insert(b"flags".to_vec(), flags.clone());
                inner.insert(b"lastIndex".to_vec(), last_index.into());
                shared_object_ref_mut(object).insert(
                    b"__thaw_regexp__".to_vec(),
                    (Value::shared_object(inner)).into(),
                );
            }
            if graph_field(description, b"m").is_some()
                || graph_field(description, b"s").is_some()
                || graph_field(description, b"re").is_some()
                || graph_field(description, b"hdl").is_some()
                || graph_field(description, b"hdo").is_some()
                || graph_field(description, b"b").is_some()
            {
                if let Some(identity) = object_identity_key(node) {
                    WRAPPER_BRANDS.with(|brands| {
                        brands.borrow_mut().insert(identity);
                    });
                }
            }
        }
        graph_token_value(graph_field(graph, b"root")?, &nodes)
    })();
    clear_unreachable_graph_nodes(&nodes, decoded.as_ref());
    decoded
}

#[no_mangle]
pub extern "C" fn thaw_json_take_graph_error() -> u8 {
    GRAPH_ERROR.with(|error| u8::from(error.replace(false)))
}

/// Returns the transferred host leases in a graph wire that was never sent
/// to a decoder. This is used only on producer-side failures after encoding.
/// The decoder remains the sole owner once dispatch begins.
#[no_mangle]
pub extern "C" fn thaw_json_discard_graph_wire(source: *const c_char) {
    if source.is_null() {
        return;
    }
    // Consume before parsing or releasing: callbacks may re-enter with the
    // same pointer, but only this invocation owns the one-shot grant. Parse
    // the producer snapshot so a mutated live buffer cannot redirect cleanup
    // to attacker-selected lease IDs or strand the original transfer.
    let Some((bytes, _bytes_match)) =
        (unsafe { thaw_arena::take_owned_graph_wire_snapshot(source) })
    else {
        return;
    };
    // A producer already failed before dispatch. Release callbacks for its
    // unconsumed wire must not replace that error or poison a later call.
    let original_host_error = HOST_ERROR.with(|slot| slot.borrow_mut().take());
    let graph = parse_graph_grant_snapshot(&bytes);
    let parse_error = thaw_json_take_parse_error() != 0;
    if !parse_error {
        if let Some(ops) = HOST_OPERATIONS.with(|slot| slot.get()) {
            if let Some(handles) =
                graph_field(unsafe { &*graph }, b"leases").and_then(|v| v.as_array())
            {
                for handle in handles.iter().filter_map(|v| v.as_f64()).filter(|handle| {
                    handle.is_finite()
                        && *handle > 0.0
                        && *handle <= 9_007_199_254_740_991.0
                        && handle.fract() == 0.0
                }) {
                    without_typed_decode_scope(|| (ops.release)(handle as u64));
                }
            }
        }
        if let Some(ops) = NAPI_HANDLE_OPERATIONS.with(|slot| slot.get()) {
            for reference in napi_wire_lease_tokens(unsafe { &*graph }) {
                without_typed_decode_scope(|| (ops.release)(reference));
            }
        }
    }
    unsafe { thaw_json_destroy(graph) };
    HOST_ERROR.with(|slot| *slot.borrow_mut() = original_host_error);
}

/// The graph wire of a flat array of numbers, booleans, `null` and `undefined` (a callback's arguments),
/// decoded in one scan. `None` for any other wire, which takes the general decoder.
fn decode_flat_graph_wire(wire: &[u8]) -> Option<Value> {
    let mut rest = std::str::from_utf8(wire)
        .ok()?
        .strip_prefix("{\"root\":{\"r\":0},\"nodes\":[{\"a\":[")?
        .strip_suffix("]}],\"leases\":[],\"napiLeases\":[]}")?;
    let mut items = Vec::new();
    while !rest.is_empty() {
        if let Some(after) = rest.strip_prefix("{\"u\":1}") {
            items.push(napi_undefined_value());
            rest = after;
        } else {
            let (token, after) = rest.strip_prefix("{\"v\":")?.split_once('}')?;
            items.push(match token {
                "null" => Value::Null,
                "true" => Value::Bool(true),
                "false" => Value::Bool(false),
                number => Value::Number(serde_json::from_str(number).ok()?),
            });
            rest = after;
        }
        if !rest.is_empty() {
            rest = rest.strip_prefix(',')?;
        }
    }
    Some(Value::shared_array(items.into_iter().collect()))
}

#[cfg(test)]
#[test]
fn flat_graph_wire_decodes_as_the_general_decoder_does() {
    let wire = |items: &str| {
        format!("{{\"root\":{{\"r\":0}},\"nodes\":[{{\"a\":[{items}]}}],\"leases\":[],\"napiLeases\":[]}}")
    };
    for items in [
        "",
        "{\"u\":1},{\"v\":0},{\"v\":-2.5},{\"v\":1e+300},{\"v\":true},{\"v\":false},{\"v\":null}",
    ] {
        let wire = wire(items);
        let flat = decode_flat_graph_wire(wire.as_bytes()).expect("a flat wire");
        let text = CString::new(wire).unwrap();
        let graph = thaw_json_parse(text.as_ptr());
        let general = decode_graph_value(unsafe { &*graph }).unwrap();
        let text_of = |value: &Value| {
            let text = thaw_json_stringify(value as *const Value as *mut Value);
            unsafe { CStr::from_ptr(text) }.to_bytes().to_vec()
        };
        assert_eq!(text_of(&flat), text_of(&general));
        unsafe { thaw_json_destroy(graph) };
    }
    // a registered flat wire's grant is consumed, as by the general decoder
    let registered = thaw_arena::owned_string(wire("{\"v\":1}"));
    assert!(unsafe { thaw_arena::register_owned_graph_wire(registered) });
    let decoded = thaw_json_graph_decode(registered);
    assert_eq!(thaw_json_take_graph_error(), 0);
    assert!(!unsafe { thaw_arena::take_owned_graph_wire(registered) });
    unsafe {
        thaw_json_destroy(decoded);
        thaw_arena::destroy_string(registered);
    }
    // anything else takes the general decoder
    for items in [
        "{\"v\":\"}\"}",
        "{\"nf\":\"NaN\"}",
        "{\"u\":1,\"fn\":\"f\"}",
        "{\"r\":0}",
        "{\"hdl\":1}",
    ] {
        assert!(
            decode_flat_graph_wire(wire(items).as_bytes()).is_none(),
            "{items}"
        );
    }
}

#[no_mangle]
pub extern "C" fn thaw_json_graph_decode(source: *const c_char) -> *mut Value {
    GRAPH_ERROR.with(|error| error.set(false));
    if source.is_null() {
        GRAPH_ERROR.with(|error| error.set(true));
        return leak(Value::Null);
    }
    let grant = unsafe { thaw_arena::take_owned_graph_wire_snapshot(source) };
    let bytes_match = grant.as_ref().is_some_and(|(_, bytes_match)| *bytes_match);
    // A mutated grant goes the general way, which rejects it and retires the producer's leases.
    if grant.is_none() || bytes_match {
        // SAFETY: `source` is a NUL-terminated wire. A flat wire has no lease to retire.
        let bytes = unsafe { CStr::from_ptr(source) }.to_bytes();
        if let Some(value) = decode_flat_graph_wire(bytes) {
            // The same reset pressure a parse of the wire adds (see `thaw_json_parse`): without it the arena
            // resets less often and the dead boxes of past callbacks wait for it.
            note_parsed_bytes(bytes);
            return leak(value);
        }
    }
    // A granted wire is parsed into a plain local tree, dropped below: a Json box would be registered with
    // the arena only to be destroyed again.
    let tree = grant.as_ref().map(|(bytes, _)| parse_wire_tree(bytes));
    let unregistered = if tree.is_none() {
        thaw_json_parse(source)
    } else {
        std::ptr::null_mut()
    };
    let parse_error = match &tree {
        Some(tree) => tree.is_none(),
        None => thaw_json_take_parse_error() != 0,
    };
    let null = Value::Null;
    let graph: &Value = match &tree {
        Some(tree) => tree.as_ref().unwrap_or(&null),
        // SAFETY: `thaw_json_parse` returned a live box.
        None => unsafe { &*unregistered },
    };
    let leases = if parse_error {
        Vec::new()
    } else {
        graph_field(graph, b"leases")
            .and_then(|v| v.as_array())
            .map(|handles| {
                handles
                    .iter()
                    .filter_map(|v| v.as_f64())
                    .filter(|handle| {
                        handle.is_finite()
                            && *handle > 0.0
                            && *handle <= 9_007_199_254_740_991.0
                            && handle.fract() == 0.0
                    })
                    .map(|handle| handle as u64)
                    .collect::<Vec<_>>()
            })
            .unwrap_or_default()
    };
    let napi_leases = if parse_error {
        Vec::new()
    } else {
        napi_wire_lease_tokens(graph)
    };
    let decoded = if parse_error
        || (grant.is_some() && !bytes_match)
        || (grant.is_none() && (!leases.is_empty() || !napi_leases.is_empty()))
    {
        None
    } else {
        decode_graph_value(graph)
    };
    // The JS encoder owns these initial references. A decoded Host node
    // independently retains its handle, including when it escapes the call.
    if grant.is_some() {
        if let Some(ops) = HOST_OPERATIONS.with(|slot| slot.get()) {
            for handle in leases {
                without_typed_decode_scope(|| (ops.release)(handle));
            }
        }
        if let Some(ops) = NAPI_HANDLE_OPERATIONS.with(|slot| slot.get()) {
            for reference in napi_leases {
                without_typed_decode_scope(|| (ops.release)(reference));
            }
        }
    }
    unsafe { thaw_json_destroy(unregistered) };
    match decoded {
        Some(value) => leak(value),
        None => {
            GRAPH_ERROR.with(|error| error.set(true));
            leak(Value::Null)
        }
    }
}

#[cfg(test)]
#[test]
fn unregistered_graph_wire_cannot_transfer_napi_lease_tokens() {
    std::thread::spawn(|| {
        thaw_json_register_napi_handle_operations(mutated_graph_retain, mutated_graph_release);
        let wire =
            CString::new(r#"{"root":{"v":null},"nodes":[],"leases":[],"napiLeases":["73"]}"#)
                .unwrap();
        let decoded = thaw_json_graph_decode(wire.as_ptr());
        assert_eq!(thaw_json_take_graph_error(), 1);
        MUTATED_GRAPH_RELEASES_73.with(|count| assert_eq!(count.get(), 0));
        MUTATED_GRAPH_RELEASES_79.with(|count| assert_eq!(count.get(), 0));
        unsafe { thaw_json_destroy(decoded) };
    })
    .join()
    .unwrap();
}

#[cfg(test)]
thread_local! {
    static MUTATED_GRAPH_RELEASES_73: std::cell::Cell<u8> = const {
        std::cell::Cell::new(0)
    };
    static MUTATED_GRAPH_RELEASES_79: std::cell::Cell<u8> = const {
        std::cell::Cell::new(0)
    };
}

#[cfg(test)]
extern "C" fn mutated_graph_retain(reference: u64) -> u64 {
    reference
}

#[cfg(test)]
extern "C" fn mutated_graph_release(reference: u64) -> u8 {
    match reference {
        73 => MUTATED_GRAPH_RELEASES_73.with(|count| count.set(count.get() + 1)),
        79 => MUTATED_GRAPH_RELEASES_79.with(|count| count.set(count.get() + 1)),
        _ => {}
    }
    u8::from(matches!(reference, 73 | 79))
}

#[cfg(test)]
#[test]
fn mutated_graph_wire_retires_only_registered_snapshot_leases() {
    std::thread::spawn(|| {
        thaw_json_register_napi_handle_operations(mutated_graph_retain, mutated_graph_release);
        let wire = thaw_arena::owned_string(
            br#"{"root":{"v":null},"nodes":[],"leases":[],"napiLeases":["73"]}"#,
        );
        assert!(unsafe { thaw_arena::register_owned_graph_wire(wire) });
        let offset = unsafe { CStr::from_ptr(wire) }
            .to_bytes()
            .windows(2)
            .position(|pair| pair == b"73")
            .unwrap();
        unsafe { wire.cast::<u8>().add(offset + 1).write(b'9') };

        thaw_json_discard_graph_wire(wire);
        MUTATED_GRAPH_RELEASES_73.with(|count| assert_eq!(count.get(), 1));
        MUTATED_GRAPH_RELEASES_79.with(|count| assert_eq!(count.get(), 0));
        thaw_json_discard_graph_wire(wire);
        MUTATED_GRAPH_RELEASES_73.with(|count| assert_eq!(count.get(), 1));
        MUTATED_GRAPH_RELEASES_79.with(|count| assert_eq!(count.get(), 0));
        unsafe { thaw_arena::destroy_string(wire) };

        let wire = thaw_arena::owned_string(
            br#"{"root":{"v":null},"nodes":[],"leases":[],"napiLeases":["73"]}"#,
        );
        assert!(unsafe { thaw_arena::register_owned_graph_wire(wire) });
        let offset = unsafe { CStr::from_ptr(wire) }
            .to_bytes()
            .windows(2)
            .position(|pair| pair == b"73")
            .unwrap();
        unsafe { wire.cast::<u8>().add(offset + 1).write(b'9') };
        let decoded = thaw_json_graph_decode(wire);
        assert_eq!(thaw_json_take_graph_error(), 1);
        unsafe { thaw_json_destroy(decoded) };
        MUTATED_GRAPH_RELEASES_73.with(|count| assert_eq!(count.get(), 2));
        MUTATED_GRAPH_RELEASES_79.with(|count| assert_eq!(count.get(), 0));
        unsafe { thaw_arena::destroy_string(wire) };
    })
    .join()
    .unwrap();
}

#[no_mangle]
pub extern "C" fn thaw_json_stringify(value: *mut Value) -> *const c_char {
    begin_stringify();
    let value = unsafe { &*value };
    stringify_value(&ordered_json(value), &[])
}

/// `thaw_json_stringify` for a thaw-js call's argument array: a Date-shaped value becomes
/// `{"__thaw_tjs_date__": ms}` (`"NaN"` for an Invalid Date) so thaw-js revives a real `Date`, and every
/// live Host lease becomes `{"__thaw_tjs_handle__": id}` so thaw-js passes the same live object.
#[no_mangle]
pub extern "C" fn thaw_json_stringify_tjs(value: *mut Value) -> *const c_char {
    DATE_WIRE.with(|flag| flag.set(true));
    DATE_IDS.with(|ids| ids.borrow_mut().clear());
    let text = thaw_json_stringify(value);
    DATE_IDS.with(|ids| ids.borrow_mut().clear());
    DATE_WIRE.with(|flag| flag.set(false));
    text
}

/// A `string` argument of a primitive thaw-js call that is not a plain string on the wire (null, or the
/// text of a framed Error): the Json the typed call would have pushed. Null for any other string, which
/// crosses as its pointer.
#[no_mangle]
pub extern "C" fn thaw_json_tjs_framed_argument(value: *const c_char) -> *mut Value {
    if !value.is_null() && !matches!(unsafe { *value } as u8, 1 | 0x1e) {
        return std::ptr::null_mut();
    }
    thaw_json_receiver_string(value)
}

/// The wire text of a [`thaw_json_tjs_framed_argument`] result; null for none.
#[no_mangle]
pub extern "C" fn thaw_json_tjs_argument_text(value: *mut Value) -> *const c_char {
    if value.is_null() {
        std::ptr::null()
    } else {
        thaw_json_stringify_tjs(value)
    }
}

/// Real `JSON.stringify(x)` returns the actual JS value `undefined`
/// (not a string) when `x` itself -- the top-level argument, not a
/// nested field/element -- is `undefined`; `typeof JSON.stringify(x)
/// === 'undefined'`, and `JSON.stringify(x) === undefined`. Thaw's own
/// compiled calling convention always returns a real `Str` here (the
/// same practical-subset choice TypeScript's own `lib.d.ts` already
/// makes for `JSON.stringify`'s declared return type -- `string`, never
/// `string | undefined`, even though this exact case makes that
/// signature unsound in real Node too), so there's no way to return a
/// genuine non-string value through this ABI. Returning the *string*
/// `"undefined"` is the closest honest approximation: it matches real
/// JS's own `String(undefined)` coercion, so the overwhelmingly common
/// usage patterns (`` `${JSON.stringify(x)}` ``, string concatenation,
/// `console.log`) read identically to real Node; a narrower,
/// defensive-only check like `JSON.stringify(x) === undefined` or
/// `typeof JSON.stringify(x) === 'undefined'` is the one thing this
/// doesn't reproduce -- a documented, narrow, honest simplification,
/// not a silent miscalculation.
fn top_level_undefined_string() -> *const c_char {
    CString::new("undefined").unwrap_or_default().into_raw()
}

thread_local! {
    /// Set while a Json value is encoded as side-table text: a Json copy of an Error then stays its
    /// string instead of serializing as the Error's props.
    static ERROR_REFS_AS_TEXT: Cell<bool> = const { Cell::new(false) };
}

/// `thaw_json_stringify_public` for storing a value (`err.key = value`): keeps Error copies as text.
#[no_mangle]
pub extern "C" fn thaw_json_encode_public(value: *mut Value) -> *const c_char {
    ERROR_REFS_AS_TEXT.with(|flag| flag.set(true));
    let text = thaw_json_stringify_public(value);
    ERROR_REFS_AS_TEXT.with(|flag| flag.set(false));
    text
}

/// The user-facing `JSON.stringify(value)` (no replacer/space) entry
/// point -- distinct from `thaw_json_stringify` precisely because that
/// one is *also* used internally for argument/result marshaling and
/// can't safely gain sentinel-omitting behavior (see its doc comment).
/// This one omits/nulls a nested napi-undefined sentinel the way real
/// `JSON.stringify` treats a real `undefined`, and special-cases the
/// top-level sentinel itself the same way (see `top_level_undefined_
/// string`'s own doc comment).
#[no_mangle]
pub extern "C" fn thaw_json_stringify_public(value: *mut Value) -> *const c_char {
    begin_stringify();
    let value = unsafe { &*value };
    if is_json_undefined(value) {
        return top_level_undefined_string();
    }
    if let Some(props) = error_lease_own_props(value) {
        return CString::new(props).unwrap_or_default().into_raw();
    }
    stringify_value(&ordered_json_omitting_undefined(value), &[])
}

/// `JSON.stringify(err)` for a root thaw-js Error lease: its own enumerable props (host query 28),
/// not the handle marker a live object otherwise writes. Only with the Error factory, and not on
/// the store path (`thaw_json_encode_public`), which keeps the marker.
fn error_lease_own_props(value: &Value) -> Option<String> {
    let Value::Host(lease) = value else {
        return None;
    };
    if ERROR_REFS_AS_TEXT.with(Cell::get)
        || ERROR_FACTORY_OPERATIONS.with(|slot| slot.get().is_none())
        || host_query(lease, 22).as_deref() != Some("1")
    {
        return None;
    }
    host_query(lease, 28)
}

#[no_mangle]
/// Prefixes a native callback exception so the JavaScript callback wrapper can
/// distinguish it from a successful JSON result.
///
/// # Safety
///
/// `message` is an opaque pending-exception owner unless it exactly aliases
/// the independently supplied `native_text` channel, which proves it is text.
pub unsafe extern "C" fn thaw_json_callback_error(message: *const c_char) -> *const c_char {
    CString::new(format!("\u{2}{}", to_str(message)))
        .unwrap_or_default()
        .into_raw()
}

/// Like `thaw_json_callback_error`, but binds the complete thrown-value packet to this exact
/// owned result pointer. The packet has no public token or text representation; the JS engine
/// callback transfers it directly to a private Error guardian before consuming the string.
///
/// # Safety
///
/// `message` must point to a valid NUL-terminated string.
#[no_mangle]
pub unsafe extern "C" fn thaw_json_callback_error_tuple(
    message: *const c_char,
    tag: i64,
    number: f64,
    bigint: i64,
    boolean: u8,
    object: *const c_void,
    native: *const c_void,
    native_text: *const c_char,
    aggregate: *const c_void,
) -> *const c_char {
    let mut roots = Vec::new();
    let mut owned_bytes = Vec::new();
    let mut copied_strings = std::collections::HashMap::new();
    for pointer in [object, native, aggregate] {
        if !pointer.is_null() && thaw_arena::contains_allocation(pointer as usize) {
            roots.push(thaw_arena::ArenaRoot::new(pointer as usize));
        }
    }
    let mut leases = Vec::new();
    for value in [object, aggregate] {
        if !value.is_null() {
            if let Some(token) = arena_owned_json_root_token(value.cast()) {
                roots.push(thaw_arena::ArenaRoot::new(token));
            }
            if let Some(lease) = exception_json_root_lease(value.cast()) {
                leases.push(lease);
            }
        }
    }
    let copy_string = |pointer: *const c_char,
                       roots: &mut Vec<thaw_arena::ArenaRoot>,
                       copied: &mut std::collections::HashMap<usize, usize>,
                       owned: &mut Vec<Box<[u8]>>|
     -> usize {
        if pointer.is_null() {
            return 0;
        }
        if let Some(&copy) = copied.get(&(pointer as usize)) {
            return copy;
        }
        if thaw_arena::contains_allocation(pointer as usize) {
            roots.push(thaw_arena::ArenaRoot::new(pointer as usize));
        }
        let bytes = unsafe { thaw_arena::NativeStr::from_ptr(pointer) }.to_bytes();
        let mut copy = bytes.to_vec();
        copy.push(0);
        let boxed = copy.into_boxed_slice();
        let address = boxed.as_ptr() as usize;
        thaw_arena::register_exception_bytes(address as *const c_char, bytes.len());
        copied.insert(pointer as usize, address);
        owned.push(boxed);
        address
    };
    // The pending slot can be an opaque owner for every typed tag. Only an
    // exact alias with the producer-proven native-text channel authorizes a
    // C-string read; tag 7 is specifically the tracked Box<Value> throw path.
    let pending_is_text = !message.is_null() && message == native_text;
    let native_error_identity = if !native_text.is_null()
        && (thaw_arena::contains_allocation(native_text as usize)
            || thaw_arena::native_error_alias(native_text as usize).is_some())
    {
        let bytes = unsafe { thaw_arena::NativeStr::from_ptr(native_text) }.to_bytes();
        let legacy_frame = bytes.first() == Some(&1) && bytes[1..].contains(&1);
        if thaw_arena::error_wire::parse_tagged(bytes).is_some() || legacy_frame {
            thaw_error_canonical_pointer(native_text.cast())
        } else {
            0
        }
    } else {
        0
    };
    let pending = if !pending_is_text {
        if !message.is_null() && thaw_arena::contains_allocation(message as usize) {
            roots.push(thaw_arena::ArenaRoot::new(message as usize));
        }
        message as usize
    } else {
        copy_string(message, &mut roots, &mut copied_strings, &mut owned_bytes)
    };
    let native_text = copy_string(
        native_text,
        &mut roots,
        &mut copied_strings,
        &mut owned_bytes,
    );
    if native_error_identity != 0 {
        // The caught Error's text is the pending message copy (its `message`) and the native
        // text copy; both name the same thrown Error, so both map to its framed identity.
        thaw_arena::register_reset_hook(reset_native_error_text_identity);
        NATIVE_ERROR_TEXT_IDENTITY.with(|table| {
            let mut table = table.borrow_mut();
            for copy in [pending, native_text] {
                if copy != 0 {
                    table.insert(copy, native_error_identity);
                }
            }
        });
        // the packet drops this after freeing the copies
        leases.push(Box::new(TextIdentityLease([pending, native_text])));
    }
    let packet = thaw_arena::exception::ExceptionPacket {
        id: 0,
        pending,
        native_text,
        native_error_identity,
        object: object as usize,
        native: native as usize,
        aggregate: aggregate as usize,
        tag,
        number: number.to_bits(),
        bigint: bigint as u64,
        boolean: u64::from(boolean),
        _roots: roots,
        _owned_bytes: owned_bytes,
        _leases: leases,
    };
    let Some((_, packet)) = thaw_arena::exception::register_packet(packet) else {
        return CString::new("native exception packet registration failed")
            .unwrap_or_default()
            .into_raw();
    };
    let text = if !pending_is_text {
        "\u{2}[native exception value]".to_owned()
    } else if native_error_identity != 0 {
        // The thrown Error's own properties (`err.code = ..`) live in a side table keyed by its identity;
        // bake them into the text as a `\u{5}` bag so the JavaScript side rebuilds them.
        format!("\u{2}{}", to_str(unsafe { thaw_error_with_props(message) }))
    } else {
        format!("\u{2}{}", to_str(message))
    };
    let pointer = thaw_arena::owned_string(text.as_bytes());
    if thaw_arena::bind_owned_exception(pointer, packet) {
        pointer
    } else {
        unsafe {
            drop(CString::from_raw(pointer));
        }
        CString::new("native exception packet binding failed")
            .unwrap_or_default()
            .into_raw()
    }
}

#[cfg(test)]
#[test]
fn null_prototype_wire_marker_is_stripped_and_inspects_as_null_prototype() {
    use std::ffi::CString;
    let text = CString::new(
        r#"{"a":1,"n":{"__thaw_tjs_nullproto__":true},"__thaw_tjs_nullproto__":true}"#,
    )
    .unwrap();
    let parsed = unsafe { &*thaw_json_parse(text.as_ptr()) };
    assert!(parsed
        .as_object()
        .is_some_and(|fields| !fields.contains_key(b"__thaw_tjs_nullproto__".as_slice())));
    assert_eq!(
        inspect_json(parsed),
        "[Object: null prototype] { a: 1, n: [Object: null prototype] {} }"
    );
    let plain = CString::new(r#"{"a":1}"#).unwrap();
    assert_eq!(
        inspect_json(unsafe { &*thaw_json_parse(plain.as_ptr()) }),
        "{ a: 1 }"
    );
}

#[cfg(test)]
#[test]
fn callback_exception_packet_uses_exact_owned_pointer_and_keeps_all_channels() {
    let message = thaw_arena::owned_string(b"text\0with-nul");
    let native_text = thaw_arena::owned_string(b"native\0provenance");
    let object = thaw_arena::thaw_arena_alloc(8, 8);
    let native = thaw_arena::thaw_arena_alloc(8, 8);
    let aggregate = thaw_arena::thaw_arena_alloc(8, 8);
    let result = unsafe {
        thaw_json_callback_error_tuple(
            message,
            4,
            f64::NAN,
            -23,
            1,
            object.cast(),
            native.cast(),
            native_text,
            aggregate.cast(),
        )
    };
    let token = unsafe { thaw_exception_native_token(result) };
    assert_ne!(token, 0);
    assert_eq!(unsafe { thaw_exception_native_token(result) }, token);
    assert_eq!(thaw_exception_token_is_live(token), 1);
    assert_eq!(thaw_arena::exception::field(token, 0), Some(4));
    assert_eq!(
        thaw_arena::exception::field(token, 1),
        Some(f64::NAN.to_bits())
    );
    assert_eq!(
        thaw_arena::exception::field(token, 2),
        Some((-23i64) as u64)
    );
    assert_eq!(thaw_arena::exception::field(token, 3), Some(1));
    assert_eq!(thaw_arena::exception::field(token, 4), Some(object as u64));
    assert_eq!(thaw_arena::exception::field(token, 5), Some(native as u64));
    assert_eq!(
        thaw_arena::exception::field(token, 7),
        Some(thaw_arena::exception::packet(token).unwrap().native_text as u64)
    );
    assert_eq!(
        thaw_arena::exception::field(token, 8),
        Some(aggregate as u64)
    );
    let packet = thaw_arena::exception::packet(token).unwrap();
    assert_eq!(
        unsafe { thaw_arena::NativeStr::from_ptr(packet.pending as *const c_char) }.to_bytes(),
        b"text\0with-nul"
    );
    assert_eq!(
        unsafe { thaw_arena::NativeStr::from_ptr(packet.native_text as *const c_char) }.to_bytes(),
        b"native\0provenance"
    );
    drop(packet);

    let lookalike =
        thaw_arena::owned_string(unsafe { thaw_arena::NativeStr::from_ptr(result) }.to_bytes());
    assert_eq!(unsafe { thaw_exception_native_token(lookalike) }, 0);
    unsafe {
        thaw_arena::destroy_string(message);
        thaw_arena::destroy_string(native_text);
        thaw_arena::destroy_string(result);
        thaw_arena::destroy_string(lookalike);
    }
    assert_eq!(thaw_exception_token_is_live(token), 0);
}

#[cfg(test)]
#[test]
fn callback_exception_packet_keeps_original_js_value_without_reading_it_as_text() {
    // Use the real tracked Box<Value> owner shape. Its pointer is deliberately
    // opaque: the callback producer must never interpret it as a C string.
    std::thread::spawn(|| {
        thaw_arena::thaw_arena_enable_tracing();
        let original =
            thaw_json_track_arena_owned_root(leak(Value::Number(serde_json::Number::from(73))));
        let native_text = thaw_arena::owned_string(b"native text");
        let result = unsafe {
            thaw_json_callback_error_tuple(
                original.cast(),
                7,
                0.0,
                0,
                0,
                original.cast(),
                std::ptr::null(),
                native_text,
                std::ptr::null(),
            )
        };
        let token = unsafe { thaw_exception_native_token(result) };
        assert_ne!(token, 0);
        let packet = thaw_arena::exception::packet(token).unwrap();
        assert_eq!(packet.pending, original as usize);
        assert_eq!(packet.object, original as usize);
        assert!(arena_owned_roots(|roots| roots
            .borrow()
            .contains_key(&(original as usize))));

        // A reset requests release, but the published packet lease keeps the
        // tracked Box alive until this exact owner is dropped.
        reset_arena_owned_json_roots(false);
        assert!(arena_owned_roots(|roots| roots
            .borrow()
            .contains_key(&(original as usize))));
        drop(packet);
        unsafe { thaw_arena::destroy_string(result) };
        assert!(!arena_owned_roots(|roots| roots
            .borrow()
            .contains_key(&(original as usize))));
        unsafe { thaw_arena::destroy_string(native_text) };
    })
    .join()
    .expect("opaque tracked Box payload remains owned without text reads");
}

#[cfg(test)]
#[test]
fn native_snapshot_preserves_text_alias_and_rebuilds_after_arena_reset() {
    let text = thaw_arena::owned_string(b"first\0second");
    let result = unsafe {
        thaw_json_callback_error_tuple(
            text,
            4,
            0.0,
            0,
            0,
            std::ptr::null(),
            std::ptr::null(),
            text,
            std::ptr::null(),
        )
    };
    let token = unsafe { thaw_exception_native_token(result) };
    assert_ne!(token, 0);
    let mut snapshot = [0_u64; 9];
    assert_eq!(
        unsafe { thaw_exception_native_snapshot(token, snapshot.as_mut_ptr()) },
        1
    );
    assert_eq!(
        snapshot[6], snapshot[7],
        "pending/native-text alias must survive materialization"
    );
    assert_ne!(
        snapshot[6],
        thaw_arena::exception::packet(token).unwrap().pending as u64
    );
    assert_eq!(
        unsafe { thaw_arena::NativeStr::from_ptr(snapshot[6] as *const c_char) }.to_bytes(),
        b"first\0second"
    );

    // The JS Error guardian still owns the source packet across a request
    // reset; another catch rematerializes fresh invocation-managed storage.
    thaw_arena::thaw_arena_reset();
    snapshot.fill(0);
    assert_eq!(
        unsafe { thaw_exception_native_snapshot(token, snapshot.as_mut_ptr()) },
        1
    );
    assert_eq!(snapshot[6], snapshot[7]);
    assert_eq!(
        unsafe { thaw_arena::NativeStr::from_ptr(snapshot[6] as *const c_char) }.to_bytes(),
        b"first\0second"
    );
    unsafe {
        thaw_arena::destroy_string(text);
        thaw_arena::destroy_string(result);
    }
}

#[cfg(test)]
#[test]
fn native_snapshot_preserves_authenticated_error_frame_identity_across_arena_reset() {
    std::thread::spawn(|| {
        thaw_arena::thaw_arena_enable_tracing();
        let wire = thaw_arena::error_wire::encode_tagged(b"TypeError", b"identity", None)
            .expect("valid error frame");
        let original = thaw_arena::arena_string(&wire);
        let result = unsafe {
            thaw_json_callback_error_tuple(
                original,
                4,
                0.0,
                0,
                0,
                std::ptr::null(),
                std::ptr::null(),
                original,
                std::ptr::null(),
            )
        };
        let token = unsafe { thaw_exception_native_token(result) };
        assert_ne!(token, 0);
        let packet = thaw_arena::exception::packet(token).unwrap();
        assert_eq!(packet.native_error_identity, original as usize);
        drop(packet);

        let mut snapshot = [0_u64; 9];
        assert_eq!(
            unsafe { thaw_exception_native_snapshot(token, snapshot.as_mut_ptr()) },
            1
        );
        assert_eq!(snapshot[6], original as u64);
        assert_eq!(snapshot[7], original as u64);
        assert_eq!(
            unsafe { thaw_arena::NativeStr::from_ptr(snapshot[7] as *const c_char) }.to_bytes(),
            wire
        );

        // The packet root keeps the original arena frame valid through reset;
        // rematerialization retains identity while that packet is still owned.
        thaw_arena::thaw_arena_reset();
        snapshot.fill(0);
        assert_eq!(
            unsafe { thaw_exception_native_snapshot(token, snapshot.as_mut_ptr()) },
            1
        );
        assert_eq!(snapshot[7], original as u64);
        assert_eq!(
            unsafe { thaw_arena::NativeStr::from_ptr(snapshot[7] as *const c_char) }.to_bytes(),
            wire
        );

        // Materialize the native catch's ordinary traced owner before releasing
        // the JS guardian, then ensure that owner alone keeps the frame alive.
        let cell = thaw_arena::thaw_arena_alloc(
            std::mem::size_of::<usize>(),
            std::mem::align_of::<usize>(),
        )
        .cast::<usize>();
        assert!(!cell.is_null());
        unsafe { cell.write(snapshot[7] as usize) };
        let capture_root = thaw_arena::ArenaRoot::new(cell as usize);
        let owned_packet = thaw_arena::take_owned_exception(result).unwrap();
        drop(owned_packet);
        unsafe { thaw_arena::destroy_string(result) };
        thaw_arena::thaw_arena_reset();
        assert!(thaw_arena::contains_allocation(original as usize));
        assert_eq!(
            unsafe { thaw_arena::NativeStr::from_ptr(cell.read() as *const c_char) }.to_bytes(),
            wire
        );
        drop(capture_root);
        thaw_arena::thaw_arena_reset();
        assert!(!thaw_arena::contains_allocation(original as usize));
    })
    .join()
    .expect("native error identity remains rooted while its packet is live");
}

#[cfg(test)]
#[test]
fn native_snapshot_object_kept_by_captured_catch_cell_survives_real_reset() {
    // Keep tracing/reset hooks private to this test thread.
    std::thread::spawn(|| {
        thaw_arena::thaw_arena_enable_tracing();
        let source = CString::new(r#"{"answer":73}"#).unwrap();
        let original = thaw_json_track_arena_owned_root(thaw_json_parse(source.as_ptr()));
        let native_text = thaw_arena::owned_string(b"opaque native text");
        let result = unsafe {
            thaw_json_callback_error_tuple(
                original.cast(),
                7,
                0.0,
                0,
                0,
                original.cast(),
                std::ptr::null(),
                native_text,
                std::ptr::null(),
            )
        };
        let token = unsafe { thaw_exception_native_token(result) };
        assert_ne!(token, 0);
        let mut snapshot = [0_u64; 9];
        assert_eq!(
            unsafe { thaw_exception_native_snapshot(token, snapshot.as_mut_ptr()) },
            1
        );
        let captured_value = snapshot[4] as usize;
        assert_ne!(captured_value, 0);

        // A generated captured catch binding is an arena cell containing the
        // restored Box<Value> pointer. Make the same edge a real tracing root.
        let cell = thaw_arena::thaw_arena_alloc(
            std::mem::size_of::<usize>(),
            std::mem::align_of::<usize>(),
        )
        .cast::<usize>();
        assert!(!cell.is_null());
        unsafe { cell.write(captured_value) };
        let capture_root = thaw_arena::ArenaRoot::new(cell as usize);
        let packet = thaw_arena::take_owned_exception(result).unwrap();
        drop(packet); // The native catch cell now owns the restored value independently.
        unsafe {
            thaw_arena::destroy_string(result);
            thaw_arena::destroy_string(native_text);
        }

        thaw_arena::thaw_arena_reset();
        let restored = unsafe { cell.read() as *mut Value };
        let answer = CString::new("answer").unwrap();
        let observed = thaw_json_get(restored, answer.as_ptr());
        assert_eq!(thaw_json_as_number(observed), 73.0);
        unsafe { thaw_json_destroy(observed) };
        assert!(arena_owned_roots(|roots| roots
            .borrow()
            .contains_key(&(restored as usize))));

        drop(capture_root);
        thaw_arena::thaw_arena_reset();
        assert!(!arena_owned_roots(|roots| roots
            .borrow()
            .contains_key(&(restored as usize))));
    })
    .join()
    .expect("captured catch cell reset control");
}

#[cfg(test)]
#[test]
fn callback_exception_packet_keeps_tracked_box_until_opaque_pending_owner_drops() {
    // A tag-zero Promise may carry an opaque Box<Value> in the pending slot.
    // Its actual tracked lease must outlive an arena reset while the packet
    // remains attached to the exact returned error pointer.
    let original = thaw_json_track_arena_owned_root(leak(Value::Null));
    let native_text = thaw_arena::owned_string(b"diagnostic");
    let result = unsafe {
        thaw_json_callback_error_tuple(
            original.cast(),
            0,
            0.0,
            0,
            0,
            original.cast(),
            std::ptr::null(),
            native_text,
            std::ptr::null(),
        )
    };
    let token = unsafe { thaw_exception_native_token(result) };
    assert_ne!(token, 0);
    assert_eq!(
        thaw_arena::exception::packet(token).unwrap().pending,
        original as usize
    );

    let missing = CString::new("missing").unwrap();
    let child = unsafe { thaw_json_take(original, missing.as_ptr()) };
    assert!(matches!(unsafe { &*original }, Value::Null));
    unsafe { thaw_json_destroy(child) };
    reset_arena_owned_json_roots(false);
    assert!(arena_owned_roots(|roots| roots
        .borrow()
        .contains_key(&(original as usize))));
    unsafe { thaw_arena::destroy_string(result) };
    assert!(!arena_owned_roots(|roots| roots
        .borrow()
        .contains_key(&(original as usize))));
    unsafe { thaw_arena::destroy_string(native_text) };
}

/// The private packet ID associated with this exact owned error pointer, or 0.
///
/// # Safety
///
/// This function compares the exact owned-result pointer only and never dereferences `text`.
#[no_mangle]
pub unsafe extern "C" fn thaw_exception_native_token(text: *const c_char) -> u64 {
    // Any pending-value tag may travel through the public JS Error carrier.
    // The private exact-pointer association, never its display text or current
    // native tag, authenticates this lookup.
    if text.is_null() {
        return 0;
    }
    thaw_arena::owned_exception(text).map_or(0, |packet| packet.id)
}

#[no_mangle]
pub extern "C" fn thaw_exception_token_is_live(id: u64) -> u8 {
    u8::from(thaw_arena::exception::is_live(id))
}

/// Pins a validated exception packet until the next arena reset so native catch slots
/// cannot outlive its copied strings or tracked JSON payloads.
/// One live packet field as raw bits: 0 tag, 1 number, 2 bigint, 3 boolean, 4 object,
/// 5 native descriptor, 6 pending text bytes, 7 native-text bytes, 8 aggregate errors.
/// Materializes the packet into a native catch's ordinary traced ownership.
/// This is deliberately one operation so aliases between pointer channels
/// stay exact, while the packet itself remains owned by its JS guardian.
#[no_mangle]
pub unsafe extern "C" fn thaw_exception_native_snapshot(id: u64, output: *mut u64) -> u8 {
    if output.is_null() {
        return 0;
    }
    let Some(packet) = thaw_arena::exception::packet(id) else {
        return 0;
    };
    let mut fields = [
        packet.tag as u64,
        packet.number,
        packet.bigint,
        packet.boolean,
        packet.object as u64,
        packet.native as u64,
        packet.pending as u64,
        packet.native_text as u64,
        packet.aggregate as u64,
    ];
    let mut aliases = std::collections::HashMap::<usize, usize>::new();
    if packet.native_text != 0 && packet.native_error_identity != 0 {
        // The authenticated framed-error pointer is rooted by the packet. Keep
        // the original native identity when a copied packet field was an exact
        // alias of that frame, rather than manufacturing a new frame per catch.
        aliases.insert(packet.native_text, packet.native_error_identity);
    }
    let mut clones = Vec::<*mut Value>::new();
    for index in [4usize, 5, 6, 7, 8] {
        let source = fields[index] as usize;
        if source == 0 {
            continue;
        }
        if let Some(&snapshot) = aliases.get(&source) {
            fields[index] = snapshot as u64;
            continue;
        }
        let snapshot = if packet
            ._owned_bytes
            .iter()
            .any(|bytes| bytes.as_ptr() as usize == source)
        {
            let bytes =
                unsafe { thaw_arena::NativeStr::from_ptr(source as *const c_char) }.to_bytes();
            thaw_arena::arena_string(bytes) as usize
        } else if arena_owned_roots(|roots| roots.borrow().contains_key(&source)) {
            let clone = unsafe { thaw_json_share(source as *const Value) };
            if clone.is_null() {
                for clone in clones.drain(..) {
                    unsafe { thaw_json_destroy(clone) };
                }
                return 0;
            }
            let tracked = thaw_json_track_arena_owned_root(clone);
            if tracked.is_null() {
                for clone in clones.drain(..) {
                    unsafe { thaw_json_destroy(clone) };
                }
                return 0;
            }
            clones.push(tracked);
            tracked as usize
        } else {
            source
        };
        if snapshot == 0 {
            for clone in clones.drain(..) {
                unsafe { thaw_json_destroy(clone) };
            }
            return 0;
        }
        aliases.insert(source, snapshot);
        fields[index] = snapshot as u64;
    }
    for (index, field) in fields.into_iter().enumerate() {
        unsafe { output.add(index).write(field) };
    }
    1
}

/// `String(NaN)`/`String(Infinity)`/`String(-Infinity)`, and the same
/// text real Node's `console.log`/template-literal coercion uses for
/// them -- shared by `thaw_json_console_string` and `thaw_json_as_string`
/// so a `NaN`/`Infinity` `any`-typed value reads the same in either.
fn non_finite_display(value: f64) -> &'static str {
    if value.is_nan() {
        "NaN"
    } else if value > 0.0 {
        "Infinity"
    } else {
        "-Infinity"
    }
}

// Converts a `Json` value into the tree `crate::inspect` formats, recognising the same
// wrapper shapes (`undefined`, non-finite numbers, RegExp, Date, Map, Set, Buffer) the
// old console formatter did. `stack` holds the containers being converted, so a cycle
// becomes a `Circular` back reference instead of an infinite walk.
thread_local! { static HOST_INSPECT_DEPTH: Cell<usize> = const { Cell::new(0) }; }

/// A live host value for `util.inspect`: arrays, Dates and plain objects are read live
/// (children recurse); everything else (functions, Errors, Map/Set, ...) keeps the host's
/// own `String(value)` text.
// ponytail: a class instance prints as a plain object (no class name query op exists).
fn host_inspect_text(lease: &Rc<HostLease>, actual_string: bool) -> crate::inspect::Node {
    use crate::inspect::Node;
    let Some(encoded) = host_query(lease, 3) else {
        return Node::Raw(String::new());
    };
    let Some(value) = JsonParser::new(encoded.as_bytes()).parse() else {
        set_host_error("Invalid host inspection text".into());
        return Node::Raw(String::new());
    };
    match (actual_string, value) {
        (true, Value::String(text)) => Node::Str(text.encode_utf16().collect()),
        (true, Value::Wtf8(bytes)) => Node::Str(wtf8_decode_utf16(&bytes)),
        (false, Value::String(text)) => Node::Raw(text.into_string()),
        (false, Value::Wtf8(bytes)) => Node::Raw(wtf8_to_string(&bytes)),
        _ => {
            set_host_error("Invalid host inspection text".into());
            Node::Raw(String::new())
        }
    }
}

fn host_inspect_node(lease: &Rc<HostLease>, stack: &mut Vec<usize>) -> crate::inspect::Node {
    use crate::inspect::{Ctor, Node};
    let Some(kind) = host_query(lease, 0) else {
        return Node::Raw(String::new());
    };
    if kind == "function" {
        if HOST_INSPECT_DEPTH.with(Cell::get) >= 4 {
            return Node::Raw("[Function]".into());
        }
        let name = match host_get_property(lease, b"name") {
            Value::String(name) => name,
            Value::Wtf8(name) => wtf8_to_string(&name).into(),
            name => {
                HOST_INSPECT_DEPTH.with(|depth| depth.set(depth.get() + 1));
                let rendered = crate::inspect::inspect(
                    &inspect_node(&name, stack),
                    &crate::inspect::InspectOptions::default(),
                );
                HOST_INSPECT_DEPTH.with(|depth| depth.set(depth.get() - 1));
                rendered.into()
            }
        };
        // A wrapper of a compiled function carries its `"<kind><name>"` label (see
        // `thaw_function_label_for`); anything else is a plain function.
        let fn_kind = match host_get_property(lease, b"__thaw_label__") {
            Value::String(label) => match label.chars().next() {
                Some('a') => crate::inspect::FnKind::Async,
                Some('g') => crate::inspect::FnKind::Generator,
                Some('A') => crate::inspect::FnKind::AsyncGenerator,
                _ => crate::inspect::FnKind::Function,
            },
            _ => crate::inspect::FnKind::Function,
        };
        return Node::Function {
            name: name.into_string(),
            kind: fn_kind,
        };
    }
    if kind != "object" {
        return host_inspect_text(lease, kind == "string");
    }
    // A thaw-js Error lease prints like the native Error it stands for (props and frames included).
    if let Some(error) = native_error_for_lease(lease) {
        return native_error_node(error, stack);
    }
    if host_query(lease, 12).as_deref() == Some("1") {
        let text = host_query(lease, 13)
            .and_then(|time| time.parse::<f64>().ok())
            .map(|time| unsafe { thaw_date_to_iso_string(time) });
        return Node::Date(text.filter(|text| !text.is_null()).map(to_str));
    }
    // A host SharedArrayBuffer prints its contents (`SharedArrayBuffer { [Uint8Contents]: <00 00>, ... }`).
    if host_query(lease, 32).as_deref() == Some("[object SharedArrayBuffer]") {
        if let Some(contents) =
            host_query(lease, 31).and_then(|json| serde_json::from_str::<Vec<u8>>(&json).ok())
        {
            return Node::Raw(crate::inspect::format_shared_array_buffer(&contents, 0));
        }
    }
    // A host typed array nested in a value prints `Uint8Array(2) [ 0, 0 ]`.
    if let Some(node) = host_query(lease, 27).and_then(|probe| typed_probe_node(&probe)) {
        return node;
    }
    // A container reached again while it is being formatted is a back reference
    // (`<ref *1>` / `[Circular *1]`); the handle id is its canonical identity.
    let id = ((lease.handle as usize) << 1) | 1;
    if stack.contains(&id) {
        return Node::Circular(id);
    }
    // A host `Map`/`Set` prints like Node's (`Map(1) { 'a' => 1 }`).
    let collection = host_query(lease, 24);
    if matches!(collection.as_deref(), Some("map" | "set"))
        && HOST_INSPECT_DEPTH.with(Cell::get) < 4
    {
        HOST_INSPECT_DEPTH.with(|depth| depth.set(depth.get() + 1));
        stack.push(id);
        let node = if collection.as_deref() == Some("map") {
            let keys = host_enumerate_values(lease, 4);
            let values = host_enumerate_values(lease, 6);
            let entries = keys
                .iter()
                .zip(values.iter())
                .map(|(key, value)| (inspect_node(key, stack), inspect_node(value, stack)))
                .collect();
            Node::Map {
                id,
                ctor: None,
                entries,
                props: Vec::new(),
            }
        } else {
            let items = host_enumerate_values(lease, 5)
                .iter()
                .map(|item| inspect_node(item, stack))
                .collect();
            Node::Set {
                id,
                ctor: None,
                items,
                props: Vec::new(),
            }
        };
        stack.pop();
        HOST_INSPECT_DEPTH.with(|depth| depth.set(depth.get() - 1));
        return node;
    }
    let array = host_query(lease, 4).as_deref() == Some("1");
    // Materialization precedes the formatter's own depth cut-off, so cap it (also ends cycles).
    if HOST_INSPECT_DEPTH.with(Cell::get) >= 4 {
        return Node::Raw(if array { "[Array]" } else { "[Object]" }.to_string());
    }
    // `Object.create(null)`: `String(value)` throws, and Node prints it with a marker prefix.
    let null_proto = !array && host_query(lease, 26).as_deref() == Some("1");
    // Standard namespace objects print as `Object [Math] {}` (Node), not their `String()` tag.
    let mut namespace_ctor = None;
    if !array && !null_proto {
        let text = host_inspect_text(lease, false);
        let namespace = match &text {
            Node::Raw(value) => ["Math", "JSON", "Reflect", "Atomics", "Intl"]
                .into_iter()
                .find(|tag| *value == format!("[object {tag}]")),
            _ => None,
        };
        if let Some(tag) = namespace {
            namespace_ctor = Some(format!("Object [{tag}]"));
        } else if lease.error_frame.get().is_none()
            && !matches!(&text, Node::Raw(value) if value == "[object Object]")
        {
            // (a caught Error's view converts to `name: message` but prints with its properties)
            return text;
        }
    }
    HOST_INSPECT_DEPTH.with(|depth| depth.set(depth.get() + 1));
    stack.push(id);
    let node = if array {
        let items = host_enumerate_values(lease, 3)
            .iter()
            .map(|item| Some(inspect_node(item, stack)))
            .collect();
        Node::Array {
            ctor: None,
            id,
            items,
            extra: Vec::new(),
        }
    } else {
        let mut fields: Fields = host_enumerable_entries(lease).into_iter().collect();
        // A caught Error's view keeps `message`/`name` off its own enumerable keys.
        let caught_error = lease.error_frame.get().is_some();
        if caught_error {
            for key in ["message", "name"] {
                if !fields.contains_key(key.as_bytes()) {
                    fields.insert(
                        key.as_bytes().to_vec(),
                        host_get_property(lease, key.as_bytes()).into(),
                    );
                }
            }
        }
        if let Some(node) = error_inspect_node(0, &fields, stack, caught_error) {
            node
        } else {
            let entries: Vec<_> = ordered_object_fields(&fields)
                .into_iter()
                .map(|(key, value)| (inspect_key(key), inspect_node(value, stack)))
                .collect();
            let (mut entries, symbols): (Vec<_>, Vec<_>) = entries
                .into_iter()
                .partition(|(key, _)| key.first() != Some(&1));
            entries.extend(symbols);
            let ctor = match (namespace_ctor, host_query(lease, 23)) {
                (Some(name), _) => Ctor::Named(name),
                (None, _) if null_proto => Ctor::NullProto,
                (None, Some(name)) if !name.is_empty() => Ctor::Named(name),
                (None, _) => Ctor::Plain,
            };
            Node::Object { id, ctor, entries }
        }
    };
    stack.pop();
    HOST_INSPECT_DEPTH.with(|depth| depth.set(depth.get() - 1));
    node
}

/// `[Name: message] { ...own props }` for an AggregateError, or for any object known to be an Error.
fn error_inspect_node(
    id: usize,
    fields: &Fields,
    stack: &mut Vec<usize>,
    known_error: bool,
) -> Option<crate::inspect::Node> {
    use crate::inspect::{Ctor, Node};

    let field = |name: &str| {
        fields
            .get(name.as_bytes())
            .and_then(|v| v.as_str())
            .map(str::to_string)
    };
    let message = field("message")?;
    let name = field("name")?;
    if !known_error
        && (name != "AggregateError"
            || !fields
                .get(b"errors".as_slice())
                .is_some_and(|errors| unsafe {
                    thaw_json_is_array(&**errors as *const Value) != 0
                }))
    {
        return None;
    }

    let header = error_header(&name, &message);
    let entries: Vec<(Vec<u16>, Node)> = ordered_object_fields(fields)
        .into_iter()
        .filter(|(key, _)| {
            ![b"message".as_slice(), b"name", b"__thaw_class__"].contains(&&key[..])
                && !key.starts_with(b"__thaw_class_identity_")
        })
        .map(|(key, value)| {
            // `errors`/`cause` are non-enumerable: Node shows them as `[errors]`.
            let label: Vec<u16> = if key == b"errors".as_slice() || key == b"cause".as_slice() {
                format!("\u{1}[{}]", String::from_utf8_lossy(key))
                    .encode_utf16()
                    .collect()
            } else {
                wtf8_decode_utf16(key)
            };
            (label, inspect_node(value, stack))
        })
        .collect();
    if id != 0 {
        stack.pop();
    }
    if entries.is_empty() {
        return Some(Node::Raw(header));
    }
    Some(Node::Object {
        id,
        ctor: if STACK_LIKE.get() {
            Ctor::Stack(header[1..header.len() - 1].to_string())
        } else {
            Ctor::Named(header)
        },
        entries,
    })
}

fn inspect_node(value: &Value, stack: &mut Vec<usize>) -> crate::inspect::Node {
    use crate::inspect::{Ctor, Node};
    if is_napi_undefined(value) {
        if let Some(label) = sentinel_accessor_label(value) {
            return Node::Raw(label.to_string());
        }
        return match sentinel_function_name(value) {
            Some(label) => function_label_node(&label),
            None => Node::Undefined,
        };
    }
    if let Some(number) = non_finite_number(value) {
        return Node::Number(number);
    }
    if is_native_iterator(value) {
        return Node::Raw("Object [Generator] {}".to_string());
    }
    if let Value::String(text) = value {
        if is_symbol_key_wire(text.as_bytes()) {
            return Node::Raw(symbol_text(text.as_bytes()));
        }
    }
    if let Some(source) = regexp_wrapper_property(value, "source") {
        let flags = regexp_wrapper_property(value, "flags")
            .and_then(|flags| flags.as_str().map(str::to_string))
            .unwrap_or_default();
        return Node::RegExp(format!(
            "/{}/{}",
            source.as_str().unwrap_or_default(),
            flags
        ));
    }
    if let Some(iso) = date_iso_string(value) {
        return Node::Date(iso);
    }
    if let Value::Host(lease) = value {
        return host_inspect_node(lease, stack);
    }
    if let Value::Bytes(bytes) = value {
        if bytes.typed != 0 {
            return bytes.typed_node();
        }
        let data = bytes.bytes().to_vec();
        return match bytes.kind() {
            0 => Node::Buffer(data),
            1 if bytes.is_shared() => {
                Node::Raw(crate::inspect::format_shared_array_buffer(&data, 0))
            }
            1 => Node::Raw(crate::inspect::format_array_buffer(&data, 0)),
            // A DataView prints its own range over the whole backing store.
            2 => {
                let (store, offset) = unsafe {
                    (
                        thaw_bytes_console_target(bytes.record),
                        thaw_bytes_byte_offset(bytes.record),
                    )
                };
                let whole = unsafe {
                    let (base, len) = (
                        thaw_bytes_data(store),
                        thaw_bytes_console_info(store, 1.0) as usize,
                    );
                    if base.is_null() {
                        &[][..]
                    } else {
                        std::slice::from_raw_parts(base, len)
                    }
                };
                Node::Raw(crate::inspect::format_data_view(
                    whole,
                    offset as usize,
                    data.len(),
                ))
            }
            _ => Node::Typed {
                name: "Uint8Array".into(),
                items: data
                    .iter()
                    .map(|&byte| Node::Number(f64::from(byte)))
                    .collect(),
                extra: Vec::new(),
            },
        };
    }
    if let Some(bytes) = branded_buffer_bytes(value) {
        return Node::Buffer(bytes);
    }
    let id = object_identity_key(value).unwrap_or(0);
    if id != 0 && matches!(value, Value::Array(_) | Value::Object(_)) {
        if stack.contains(&id) {
            return Node::Circular(id);
        }
        stack.push(id);
    }
    let node = match value {
        Value::Null => Node::Null,
        Value::Bool(value) => Node::Bool(*value),
        Value::Number(number) => Node::Number(number.as_f64().unwrap_or(f64::NAN)),
        Value::BigInt(text) => Node::BigInt(text.clone()),
        Value::String(text) if is_symbol_key_wire(text.as_bytes()) => {
            Node::Raw(symbol_text(text.as_bytes()))
        }
        Value::Wtf8(bytes) if is_symbol_key_wire(bytes) => Node::Raw(symbol_text(bytes)),
        Value::String(text) => {
            tagged_error_node(&live_error_bytes(text.as_bytes()), stack, error_ref(value))
                .unwrap_or_else(|| Node::Str(text.encode_utf16().collect()))
        }
        Value::Wtf8(bytes) => tagged_error_node(bytes, stack, None)
            .unwrap_or_else(|| Node::Str(wtf8_decode_utf16(bytes))),
        Value::Array(items) => {
            let items = shared_array_ref(items);
            let array = match value {
                Value::Array(shared) => shared,
                _ => unreachable!(),
            };
            let converted = items
                .iter()
                .enumerate()
                .map(|(index, item)| {
                    array_has_index(array, index).then(|| inspect_node(item, stack))
                })
                .collect();
            Node::Array {
                ctor: None,
                id,
                items: converted,
                extra: Vec::new(),
            }
        }
        Value::Object(shared) => {
            let fields = shared_object_ref(shared);
            if let Some(state) = fields
                .get(b"__thaw_promise_state__".as_slice())
                .and_then(|v| v.as_f64())
            {
                // `console.log(promise)`: the codegen marshals the settled value into this wrapper.
                let value = fields.get(b"value".as_slice());
                let reason_tag = fields
                    .get(b"__thaw_promise_reason_tag__".as_slice())
                    .and_then(|v| v.as_f64());
                let settled = match (state as u8, reason_tag) {
                    (0, _) => None,
                    (2, Some(tag)) => Some(match tag as u8 {
                        1 => value.map_or(Node::Undefined, |value| inspect_node(value, stack)),
                        3 => Node::Bool(matches!(
                            fields
                                .get(b"__thaw_promise_reason_bool__".as_slice())
                                .map(|v| &**v),
                            Some(Value::Bool(true))
                        )),
                        6 => Node::Null,
                        _ => Node::Undefined,
                    }),
                    _ => Some(value.map_or(Node::Undefined, |value| inspect_node(value, stack))),
                };
                Node::Promise {
                    state: state as u8,
                    value: settled.map(Box::new),
                }
            } else if let Some(items @ Value::Array(_)) =
                fields.get(b"__thaw_array_items__".as_slice()).map(|v| &**v)
            {
                // console.log of an `extends Array` instance: its items plus own properties.
                let mut node = inspect_node(items, stack);
                if let Node::Array { ctor, extra, .. } = &mut node {
                    *ctor = subclass_name(fields);
                    *extra = subclass_props(fields, stack);
                }
                node
            } else if let Some(entries) = fields
                .get(b"__thaw_map_entries__".as_slice())
                .and_then(|v| v.as_array())
            {
                let entries = entries
                    .iter()
                    .filter_map(|entry| {
                        let [key, value] = entry.as_array()?.as_slice() else {
                            return None;
                        };
                        Some((inspect_node(key, stack), inspect_node(value, stack)))
                    })
                    .collect();
                Node::Map {
                    id,
                    ctor: subclass_name(fields),
                    entries,
                    props: subclass_props(fields, stack),
                }
            } else if let Some(values) = fields
                .get(b"__thaw_set_values__".as_slice())
                .and_then(|v| v.as_array())
            {
                Node::Set {
                    id,
                    ctor: subclass_name(fields),
                    items: values
                        .iter()
                        .map(|item| inspect_node(item, stack))
                        .collect(),
                    props: subclass_props(fields, stack),
                }
            } else {
                // console.log of a typed class instance carries its most-derived class name
                // under a private key (see `compile_native_object_to_json_with_undefined`).
                let class = fields
                    .get(b"__thaw_class__".as_slice())
                    .and_then(|v| v.as_str())
                    .map(str::to_string);
                let field = |name: &str| {
                    fields
                        .get(name.as_bytes())
                        .and_then(|v| v.as_str())
                        .map(str::to_string)
                };
                if let Some(node) = error_inspect_node(id, fields, stack, false) {
                    return node;
                }
                if class.as_deref() == Some("RegExp") {
                    if let (Some(source), Some(flags)) = (field("source"), field("flags")) {
                        if id != 0 {
                            stack.pop();
                        }
                        return Node::RegExp(format!("/{source}/{flags}"));
                    }
                }
                if class.as_deref() == Some("Date") {
                    if let Some(timestamp) = fields
                        .get(b"timestamp".as_slice())
                        .and_then(|value| value.as_f64().or_else(|| non_finite_number(value)))
                    {
                        if id != 0 {
                            stack.pop();
                        }
                        let text = unsafe { thaw_date_to_iso_string(timestamp) };
                        return Node::Date((!text.is_null()).then(|| to_str(text)));
                    }
                }
                let entries = ordered_object_fields(fields)
                    .into_iter()
                    .filter(|(key, _)| {
                        *key != b"__thaw_class__".as_slice()
                            && !is_private_slot_key(key)
                            && !key_is_hidden(shared, key)
                    })
                    .map(|(key, value)| (inspect_key(key), inspect_node(value, stack)))
                    .collect::<Vec<_>>();
                // Node lists enumerable symbol keys after the string keys.
                let (mut entries, symbols): (Vec<_>, Vec<_>) = entries
                    .into_iter()
                    .partition(|(key, _)| key.first() != Some(&1));
                entries.extend(symbols);
                let null_proto = object_identity_key(value).is_some_and(|key| {
                    PROTOTYPES.with(|table| matches!(table.borrow().get(&key), Some(Value::Null)))
                });
                let ctor = match class {
                    _ if null_proto && class.is_none() => Ctor::NullProto,
                    // module-scoped classes are mangled `__thawmod<N>_Name`
                    Some(name) if name != "Object" => {
                        let plain = match name.strip_prefix("__thawmod") {
                            Some(rest) => rest
                                .split_once('_')
                                .map_or(name.clone(), |(_, plain)| plain.to_string()),
                            None => name,
                        };
                        // A monomorphised generic class is named `Box__thaw_f64`.
                        Ctor::Named(plain.split("__thaw_").next().unwrap_or(&plain).to_string())
                    }
                    _ => Ctor::Plain,
                };
                Node::Object { id, ctor, entries }
            }
        }
        Value::Host(_) | Value::Bytes(_) => unreachable!("handled above"),
    };
    if id != 0 && matches!(value, Value::Array(_) | Value::Object(_)) {
        stack.pop();
    }
    node
}

/// The inspector key for a stored property key: a Symbol key's wire text prints as
/// `[Symbol(desc)]` (the inspector shows a `\u{1}`-prefixed key verbatim).
fn inspect_key(key: &[u8]) -> Vec<u16> {
    if !is_symbol_key_wire(key) {
        return wtf8_decode_utf16(key);
    }
    format!("\u{1}[{}]", symbol_text(key))
        .encode_utf16()
        .collect()
}

/// `Symbol(desc)` for a Symbol's wire text.
fn symbol_text(key: &[u8]) -> String {
    let description = if let Some(name) = key.strip_prefix(b"\x1f@@") {
        format!("Symbol.{}", String::from_utf8_lossy(name))
    } else {
        let rest = &key[1..];
        let rest = rest.strip_prefix(b"R").unwrap_or(rest);
        let digits = rest.iter().take_while(|byte| byte.is_ascii_digit()).count();
        String::from_utf8_lossy(rest.get(digits + 1..).unwrap_or_default()).into_owned()
    };
    format!("Symbol({description})")
}

/// The class name console.log tags a `Map`/`Set` subclass wrapper with
/// (module-scoped classes are mangled `__thawmod<N>_Name`).
fn subclass_name(fields: &Fields) -> Option<String> {
    let name = fields.get(b"__thaw_class__".as_slice())?.as_str()?;
    let plain = match name.strip_prefix("__thawmod") {
        Some(rest) => rest.split_once('_').map_or(name, |(_, plain)| plain),
        None => name,
    };
    // A monomorphised generic class is named `Q__thaw_f64`.
    Some(plain.split("__thaw_").next().unwrap_or(plain).to_string())
}

/// Own properties of a `Map`/`Set` subclass wrapper (everything not private to the encoding).
fn subclass_props(
    fields: &Fields,
    stack: &mut Vec<usize>,
) -> Vec<(Vec<u16>, crate::inspect::Node)> {
    ordered_object_fields(fields)
        .into_iter()
        .filter(|(key, _)| !key.starts_with(b"__thaw_"))
        .map(|(key, value)| (wtf8_decode_utf16(key), inspect_node(value, stack)))
        .collect()
}

thread_local! {
    /// Uncaught-error reports: a frameless Error prints like Node's, which always has a stack
    /// (`Name: message` unbracketed, multi-line layout once it has entries).
    static STACK_LIKE: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// Node's rendering of an error with no stack frames: `[Name: message]` (`[Name]` when empty).
fn error_header(name: &str, message: &str) -> String {
    if message.is_empty() {
        format!("[{name}]")
    } else {
        format!("[{name}: {message}]")
    }
}

/// Whether the `\u{5}` property bag of a frame suffix holds `key`.
fn frame_bag_has(suffix: &[u8], key: &[u8]) -> bool {
    suffix
        .iter()
        .position(|byte| *byte == 5)
        .and_then(|at| JsonParser::new(&suffix[at + 1..]).parse())
        .and_then(|bag| bag.as_object().map(|object| object.contains_key(key)))
        .unwrap_or(false)
}

/// The string value of `key` in the frame's `\u{5}` bag (a hidden `\0` key included), if any.
fn frame_bag_text(suffix: &[u8], key: &[u8]) -> Option<String> {
    let at = suffix.iter().position(|byte| *byte == 5)?;
    let bag = JsonParser::new(&suffix[at + 1..]).parse()?;
    match &**bag.as_object()?.get(key)? {
        Value::String(text) => Some(text.clone().into_string()),
        _ => None,
    }
}

/// A native Error nested in an inspected value prints with its props and frames, like `console.log` of it.
fn native_error_node(error: *const c_char, stack: &mut Vec<usize>) -> crate::inspect::Node {
    use crate::inspect::Node;
    let id = error as usize;
    if stack.contains(&id) {
        return Node::Circular(id);
    }
    stack.push(id);
    let bytes = unsafe { CStr::from_ptr(thaw_error_with_props(error)) }.to_bytes();
    let node = tagged_error_node(bytes, stack, Some(error))
        .unwrap_or_else(|| Node::Raw(to_str(unsafe { thaw_error_to_string(error) })));
    stack.pop();
    node
}

/// An Error prop value (a cause or an own prop): a native Error marker prints as that Error.
fn inspect_error_field(value: &Value, stack: &mut Vec<usize>) -> crate::inspect::Node {
    match native_error_for_marker(value) {
        Some(error) => native_error_node(error, stack),
        None => inspect_node(&live_handle_prop(value.clone()), stack),
    }
}

/// A thrown `Error` carried as a tagged string (`\u{1}Name\u{1}..` frame) nested inside a value.
/// Props baked into the text (`thaw_error_with_props`'s `\u{5}` bag, a cause) print like Node:
/// `[Name: message] { code: 'E_X' }`, or `<stack> {\n  code: 'E_X'\n}` when `stack` was overridden
/// with frames.
///
/// `live` is the framed Error the bytes were read from; its call-stack frames follow the header
/// like Node's stack (a copy without identity stays bracketed).
fn tagged_error_node(
    bytes: &[u8],
    stack: &mut Vec<usize>,
    live: Option<*const c_char>,
) -> Option<crate::inspect::Node> {
    use crate::inspect::{Ctor, Node};
    let frame = thaw_arena::error_wire::parse_tagged(bytes)?;
    let mut fields = Fields::new();
    add_error_suffix_properties(&mut fields, frame.suffix, false);
    let text =
        |fields: &mut Fields, key: &[u8]| match fields.shift_remove(key).map(Slot::into_value) {
            Some(Value::String(text)) => Some(text),
            _ => None,
        };
    let name = fields
        .get(b"name".as_slice())
        .and_then(|v| v.as_str())
        .map(str::to_string)
        .unwrap_or_else(|| {
            let chain = frame
                .chain
                .split(|byte| *byte == 0x1f)
                .next()
                .unwrap_or(b"Error");
            String::from_utf8_lossy(chain).into_owned()
        });
    // A Node-internal error (`\0node`) with an `ERR_` code prints as `Name [CODE]: message`.
    let name = match (
        frame_bag_text(frame.suffix, b"\0node"),
        fields.get(b"code".as_slice()).and_then(|v| v.as_str()),
    ) {
        (Some(_), Some(code)) if code.starts_with("ERR_") => format!("{name} [{code}]"),
        _ => name,
    };
    let message = text(&mut fields, b"message")
        .unwrap_or_else(|| (String::from_utf8_lossy(frame.display).into_owned()).into());
    let mut stack_like = false;
    let mut base = match text(&mut fields, b"stack") {
        Some(stack) if stack.contains("\n    at ") => stack.into_string(),
        Some(stack) => format!("[{stack}]"),
        None => {
            let frames = live
                .map(|error| unsafe { CStr::from_ptr(thaw_error_frames(error)) }.to_string_lossy())
                .unwrap_or_default();
            // The lone placeholder frame of an Error that captured none stays stackless.
            if frames.is_empty() || frames == "\n    at <anonymous>" {
                if STACK_LIKE.get() {
                    stack_like = true;
                    if message.is_empty() {
                        name.clone()
                    } else {
                        format!("{name}: {message}")
                    }
                } else {
                    error_header(&name, &message)
                }
            } else {
                let header = error_header(&name, &message);
                format!("{}{frames}", &header[1..header.len() - 1])
            }
        }
    };
    // An Error an emitter threw for an 'error' event nobody listened to names the emitter (`\0emit`, the class
    // name, empty for a plain EventEmitter), like Node's enhanced stack.
    if let Some(on) = frame_bag_text(frame.suffix, b"\0emit") {
        base.push_str("\nEmitted 'error' event");
        if !on.is_empty() {
            base.push_str(&format!(" on {on} instance"));
        }
        base.push_str(" at:");
    }
    // Node drops `name`/`message` from the key list when the stack already shows them.
    // A `cause` from the frame's cause marker (the constructor option) is non-enumerable.
    let marker_cause = (frame.suffix.contains(&2) && !frame_bag_has(frame.suffix, b"cause"))
        || frame_bag_has(frame.suffix, b"\x02cause");
    // Node lists a hidden `cause` after the enumerable keys.
    let hidden_cause = if marker_cause {
        fields.shift_remove(b"cause".as_slice())
    } else {
        None
    };
    for key in [b"name".as_slice(), b"message"] {
        if fields
            .get(key)
            .and_then(|v| v.as_str())
            .is_some_and(|value| base.contains(value))
        {
            fields.shift_remove(key);
        }
    }
    let mut entries: Vec<(Vec<u16>, Node)> = ordered_object_fields(&fields)
        .into_iter()
        .map(|(key, value)| {
            // `errors` is non-enumerable on an AggregateError: Node shows it as `[errors]`.
            let label = if name == "AggregateError" && key == b"errors".as_slice() {
                "\u{1}[errors]".encode_utf16().collect()
            } else {
                wtf8_decode_utf16(key)
            };
            (label, inspect_error_field(value, stack))
        })
        .collect();
    if let Some(cause) = hidden_cause {
        entries.push((
            "\u{1}[cause]".encode_utf16().collect(),
            inspect_error_field(&cause, stack),
        ));
    }
    Some(if entries.is_empty() {
        if base.contains('\n') {
            Node::ErrorStack(base)
        } else {
            Node::Raw(base)
        }
    } else {
        Node::Object {
            id: 0,
            ctor: if stack_like {
                Ctor::Stack(base)
            } else {
                Ctor::Named(base)
            },
            entries,
        }
    })
}

/// `console.log(error)` for a lone Error value: the plain `Name: message` line unless the error
/// carries props or a `stack` override, which print like Node's `util.inspect`.
///
/// # Safety
/// `value` must be null or a valid NUL-terminated string.
#[no_mangle]
pub unsafe extern "C" fn thaw_error_inspect(value: *const c_char) -> *const c_char {
    unsafe { error_inspect(value, false) }
}

/// `console.log(error)`: `thaw_error_inspect` plus the Error's call-stack frames and every own
/// property, `cause` and `errors` entry, like Node.
///
/// # Safety
/// `value` must be null or a valid NUL-terminated string.
#[no_mangle]
pub unsafe extern "C" fn thaw_error_console_inspect(value: *const c_char) -> *const c_char {
    // Node's Errors always carry a stack, so a frameless one lays out like one.
    let outer = STACK_LIKE.replace(true);
    let text = unsafe { error_inspect(value, true) };
    STACK_LIKE.set(outer);
    text
}

unsafe fn error_inspect(value: *const c_char, console: bool) -> *const c_char {
    if value.is_null() {
        return value;
    }
    // A string that only starts with U+0001 is plain text, not a framed Error.
    let raw = unsafe { CStr::from_ptr(value) }.to_bytes();
    if raw.first() == Some(&1) && !is_error_frame_text(raw) {
        return value;
    }
    // A thrown record's display text (`\u{1}Name\u{1}message\u{5}{props}`) carries its own props in the
    // legacy bag; the inspector reads the framed form.
    let value = legacy_props_text_to_tagged(raw).unwrap_or(value);
    // A Json copy of an Error prints the live Error it refers to.
    let value = error_ref_bytes(unsafe { CStr::from_ptr(value) }.to_bytes()).unwrap_or(value);
    let merged = unsafe { thaw_error_with_props(value) };
    let bytes = unsafe { CStr::from_ptr(merged) }.to_bytes();
    // A bag holding only `errors`/`name` (an AggregateError) keeps the existing plain rendering.
    let has_extras = thaw_arena::error_wire::parse_tagged(bytes).is_some_and(|frame| {
        // A constructor `cause` (the `\u{2}` suffix) prints as `[cause]` like in Node.
        frame.suffix.contains(&2)
            || frame
                .suffix
                .iter()
                .position(|byte| *byte == 5)
                .is_some_and(|at| {
                    JsonParser::new(&frame.suffix[at + 1..])
                        .parse()
                        .is_some_and(|bag| {
                            bag.as_object().is_some_and(|object| {
                                object.keys().any(|key| {
                                    STACK_LIKE.get() || (key != b"errors" && key != b"name")
                                })
                            })
                        })
                })
    });
    // A frameless error (a foreign one) keeps the plain `Name: message` line.
    let framed = console && unsafe { *value } == 1 && {
        let frames = unsafe { CStr::from_ptr(thaw_error_frames(value)) }.to_bytes();
        !frames.is_empty() && frames != b"\n    at <anonymous>"
    };
    if !(has_extras || framed) {
        return unsafe { thaw_error_to_string(value) };
    }
    let live = if console { Some(value) } else { None };
    match tagged_error_node(bytes, &mut Vec::new(), live) {
        Some(node) => thaw_arena::owned_string(crate::inspect::inspect(
            &node,
            &crate::inspect::InspectOptions::default(),
        )),
        None => unsafe { thaw_error_to_string(value) },
    }
}

/// `\u{1}Name\u{1}message\u{5}{json}` (no other markers) as the framed wire form with the bag kept as suffix.
fn legacy_props_text_to_tagged(raw: &[u8]) -> Option<*const c_char> {
    if thaw_arena::error_wire::parse_tagged(raw).is_some() {
        return None;
    }
    let bag = raw.iter().position(|byte| *byte == 5)?;
    let (head, bag) = raw.split_at(bag);
    let split = head.get(1..)?.iter().position(|byte| *byte == 1)? + 1;
    let (name, message) = (&head[1..split], &head[split + 1..]);
    // an optional `\u{3}code` segment sits between the message and the bag (`frame_error`'s wire)
    let (message, code) = match message.iter().position(|byte| matches!(byte, 2..=4)) {
        None => (message, None),
        Some(at)
            if message[at] == 3 && !message[at + 1..].iter().any(|byte| matches!(byte, 2..=4)) =>
        {
            (&message[..at], Some(&message[at..]))
        }
        Some(_) => return None,
    };
    let mut wire = thaw_arena::error_wire::encode_tagged(name, message, None)?;
    wire.extend_from_slice(code.unwrap_or_default());
    wire.extend_from_slice(bag);
    Some(thaw_arena::owned_string(wire) as *const c_char)
}

/// Whether `bytes` could be a framed Error string (`\u{1}Name\u{1}message`). A user string
/// that merely starts with U+0001 has no closing frame delimiter and stays a plain string.
fn is_error_frame_text(bytes: &[u8]) -> bool {
    bytes.first() == Some(&1) && bytes[1..].contains(&1)
}

/// `util.inspect(value)` with Node's default options.
fn inspect_json(value: &Value) -> String {
    crate::inspect::inspect(
        &inspect_node(value, &mut Vec::new()),
        &crate::inspect::InspectOptions::default(),
    )
}

/// `util.inspect(value)`: strings are quoted, unlike `console.log`'s bare top-level string.
///
/// # Safety
/// `value` must point to a valid JSON `Value`.
#[no_mangle]
pub unsafe extern "C" fn thaw_json_inspect(value: *const Value) -> *const c_char {
    thaw_arena::owned_string(inspect_json(unsafe { &*value }))
}

/// `util.inspect` of a byte buffer given as a JSON number array (`console.log(Buffer)`).
/// `kind` 1 prints an `ArrayBuffer`, 2 a `DataView`, 3 a plain `Uint8Array` (`bytes` is then its whole store).
#[no_mangle]
pub extern "C" fn thaw_json_buffer_inspect(
    value: *mut Value,
    kind: f64,
    offset: f64,
    length: f64,
) -> *const c_char {
    let bytes: Vec<u8> = unsafe { &*value }
        .as_array()
        .map(|items| {
            items
                .iter()
                .map(|item| item.as_f64().unwrap_or(0.0) as u8)
                .collect()
        })
        .unwrap_or_default();
    thaw_arena::owned_string(match kind as u8 {
        1 => crate::inspect::format_array_buffer(&bytes, 0),
        4 => crate::inspect::format_shared_array_buffer(&bytes, 0),
        2 => crate::inspect::format_data_view(&bytes, offset as usize, length as usize),
        3 => crate::inspect::inspect(
            &crate::inspect::Node::Typed {
                name: "Uint8Array".into(),
                items: bytes
                    .iter()
                    .map(|&byte| crate::inspect::Node::Number(f64::from(byte)))
                    .collect(),
                extra: Vec::new(),
            },
            &crate::inspect::InspectOptions::default(),
        ),
        _ => crate::inspect::inspect(
            &crate::inspect::Node::Buffer(bytes),
            &crate::inspect::InspectOptions::default(),
        ),
    })
}

/// `console.log` of a live JS value: the typed-array probe's JSON when it is one, else
/// the already-computed fallback text.
#[no_mangle]
pub extern "C" fn thaw_console_typed_or(
    probe: *const c_char,
    fallback: *const c_char,
) -> *const c_char {
    if probe.is_null() {
        return fallback;
    }
    let Some(node) = typed_probe_node(&to_str(probe)) else {
        return fallback;
    };
    thaw_arena::owned_string(crate::inspect::inspect(
        &node,
        &crate::inspect::InspectOptions::default(),
    ))
}

/// The inspector node for a typed-array probe (`{"n":name,"v":[text, ..],"e":[[key,tag,text], ..]}`).
/// `e` (non-index own properties, primitives only) is optional.
fn typed_probe_node(probe: &str) -> Option<crate::inspect::Node> {
    let json = serde_json::from_str::<serde_json::Value>(probe).ok()?;
    let name = json.get("n")?.as_str()?.to_string();
    if name == "SharedArrayBuffer" {
        let bytes = serde_json::from_value::<Vec<u8>>(json.get("b")?.clone()).ok()?;
        return Some(crate::inspect::Node::Raw(
            crate::inspect::format_shared_array_buffer(&bytes, 0),
        ));
    }
    if name == "Buffer" {
        let bytes = json
            .get("v")?
            .as_array()?
            .iter()
            .map(|item| item.as_str()?.parse::<u8>().ok())
            .collect::<Option<Vec<_>>>()?;
        return Some(crate::inspect::Node::Buffer(bytes));
    }
    let items = json
        .get("v")?
        .as_array()?
        .iter()
        .map(|item| {
            let text = item.as_str()?;
            Some(match text.strip_suffix('n') {
                Some(digits) => crate::inspect::Node::BigInt(digits.to_string()),
                None => crate::inspect::Node::Number(text.parse().ok()?),
            })
        })
        .collect::<Option<Vec<_>>>()?;
    let extra = match json.get("e").and_then(|entries| entries.as_array()) {
        Some(entries) => entries
            .iter()
            .map(|entry| {
                let [key, tag, text] = entry.as_array()?.as_slice() else {
                    return None;
                };
                let (key, tag, text) = (key.as_str()?, tag.as_str()?, text.as_str()?);
                let value = match tag {
                    "s" => crate::inspect::Node::Str(text.encode_utf16().collect()),
                    "n" => crate::inspect::Node::Number(text.parse().ok()?),
                    "g" => crate::inspect::Node::BigInt(text.to_string()),
                    "b" => crate::inspect::Node::Bool(text == "true"),
                    "u" => crate::inspect::Node::Undefined,
                    "l" => crate::inspect::Node::Null,
                    _ => return None,
                };
                Some((key.encode_utf16().collect(), value))
            })
            .collect::<Option<Vec<_>>>()?,
        None => Vec::new(),
    };
    Some(crate::inspect::Node::Typed { name, items, extra })
}

#[no_mangle]
pub extern "C" fn thaw_json_console_string(value: *mut Value) -> *const c_char {
    let value = unsafe { &*value };
    let text = match value {
        // A bare top-level string prints unquoted; everything else (including a nested
        // string) goes through `util.inspect`.
        Value::String(text) if is_error_frame_text(text.as_bytes()) => {
            CString::new(text.as_bytes())
                .ok()
                .map(|owned| to_str(unsafe { thaw_error_console_inspect(owned.as_ptr()) }))
                .unwrap_or_else(|| text.clone().into_string())
        }
        Value::String(value) if is_symbol_key_wire(value.as_bytes()) => {
            symbol_text(value.as_bytes())
        }
        Value::String(value) => value.clone().into_string(),
        Value::Wtf8(bytes) => wtf8_to_string(bytes),
        other => inspect_json(other),
    };
    thaw_arena::owned_string(text)
}

/// `util.format` over an args array (`console.log("%s is %d", a, b, ...)`): the first string
/// consumes `%s %d %i %f %j %o %O %c %%` against the following args; the rest are appended
/// space-separated (strings bare, everything else `util.inspect`ed).
#[no_mangle]
pub extern "C" fn thaw_console_format(args: *mut Value) -> *const c_char {
    let args: Vec<Value> = unsafe { &*args }
        .as_array()
        .map(|items| items.iter().map(|slot| (**slot).clone()).collect())
        .unwrap_or_default();
    thaw_arena::owned_string(console_format(&args))
}

/// The `util.inspect` options a `console.dir(value, options)` call can set.
fn console_inspect_options(options: Option<&Value>) -> crate::inspect::InspectOptions {
    let mut result = crate::inspect::InspectOptions::default();
    let Some(map) = options.and_then(|v| v.as_object()) else {
        return result;
    };
    let number = |key: &str| map.get(key.as_bytes()).and_then(|v| v.as_f64());
    match map.get(&b"depth"[..]).map(|v| &**v) {
        Some(Value::Null) => result.depth = None,
        Some(Value::Number(n)) => result.depth = Some(n.as_f64().unwrap_or(2.0).max(0.0) as usize),
        _ => {}
    }
    if let Some(n) = number("breakLength") {
        result.break_length = n.clamp(0.0, (1u32 << 30) as f64) as usize;
    }
    if let Some(n) = number("compact") {
        result.compact = n.max(0.0) as usize;
    }
    if let Some(n) = number("maxArrayLength") {
        result.max_array_length = n.max(0.0) as usize;
    }
    if let Some(n) = number("maxStringLength") {
        result.max_string_length = n.max(0.0) as usize;
    }
    if let Some(Value::Bool(flag)) = map.get(&b"showHidden"[..]).map(|v| &**v) {
        result.show_hidden = *flag;
    }
    result
}

/// `console.dir(value, options)`: `util.inspect` with the given options (strings stay quoted).
/// `options` may be null.
#[no_mangle]
pub extern "C" fn thaw_console_dir_text(value: *mut Value, options: *mut Value) -> *const c_char {
    let (value, options) = (unsafe { &*value }, unsafe { options.as_ref() });
    thaw_arena::owned_string(crate::inspect::inspect(
        &inspect_node(value, &mut Vec::new()),
        &console_inspect_options(options),
    ))
}

/// Node's `console.table` cell rendering (`depth: 0`, `maxArrayLength: 3`, no line breaking).
fn console_table_cell(value: &Value) -> String {
    if value.as_object().is_some_and(|fields| fields.len() > 2) {
        return "[Object]".into();
    }
    crate::inspect::inspect(
        &inspect_node(value, &mut Vec::new()),
        &crate::inspect::InspectOptions {
            depth: Some(0),
            max_array_length: 3,
            break_length: 1 << 30,
            ..Default::default()
        },
    )
}

/// Own enumerable keys of a table row, as Node's `Object.keys` lists them.
fn console_table_keys(value: &Value) -> Vec<String> {
    match value {
        Value::Array(_) => (0..value.as_array().map_or(0, Vec::len))
            .map(|i| i.to_string())
            .collect(),
        Value::Object(_) => value
            .as_object()
            .map(|fields| {
                fields
                    .keys()
                    .map(|key| String::from_utf8_lossy(key).into_owned())
                    .collect()
            })
            .unwrap_or_default(),
        _ => Vec::new(),
    }
}

fn console_table_get(value: &Value, key: &str) -> Option<Value> {
    match value {
        Value::Array(_) => value
            .as_array()?
            .get(key.parse::<usize>().ok()?)
            .map(|slot| (**slot).clone()),
        Value::Object(_) => value
            .as_object()?
            .get(key.as_bytes())
            .map(|slot| (**slot).clone()),
        _ => None,
    }
}

/// `console.table(data, columns)`: Node's box-drawing table; a non-object prints like `console.log`.
/// ponytail: Map/Set inputs and double-width characters are not modelled.
fn console_table_text(data: &Value, columns: Option<&Value>) -> String {
    if !matches!(data, Value::Array(_) | Value::Object(_)) {
        return console_format(std::slice::from_ref(data));
    }
    // A Map/Set lists its entries under `(iteration index)` with `Key`/`Values` columns.
    if let Some(fields) = data.as_object() {
        let map = fields
            .get(b"__thaw_map_entries__".as_slice())
            .and_then(|v| v.as_array());
        let set = fields
            .get(b"__thaw_set_values__".as_slice())
            .and_then(|v| v.as_array());
        if map.is_some() || set.is_some() {
            let items = map.or(set).unwrap();
            let mut index = Vec::new();
            let (mut keys, mut values) = (Vec::new(), Vec::new());
            for (i, item) in items.iter().enumerate() {
                index.push(i.to_string());
                match map.and(item.as_array()) {
                    Some(pair) if pair.len() == 2 => {
                        keys.push(console_table_cell(&pair[0]));
                        values.push(console_table_cell(&pair[1]));
                    }
                    _ => values.push(console_table_cell(item)),
                }
            }
            let rows = index.len();
            let mut head = vec!["(iteration index)".to_string()];
            let mut cols = vec![index];
            if map.is_some() {
                head.push("Key".into());
                cols.push(keys);
            }
            head.push("Values".into());
            cols.push(values);
            return console_table_render(head, cols, rows);
        }
    }
    let index_keys = console_table_keys(data);
    let properties: Option<Vec<String>> = columns.and_then(|v| v.as_array()).map(|items| {
        items
            .iter()
            .map(|item| console_format(std::slice::from_ref(item)))
            .collect()
    });
    let rows = index_keys.len();
    let mut table: Vec<(String, Vec<String>)> = Vec::new();
    let mut primitives = vec![String::new(); rows];
    let mut has_primitives = false;
    for (row, index) in index_keys.iter().enumerate() {
        let item = console_table_get(data, index).unwrap_or(Value::Null);
        let primitive = !matches!(item, Value::Array(_) | Value::Object(_));
        if properties.is_none() && primitive {
            has_primitives = true;
            primitives[row] = console_table_cell(&item);
            continue;
        }
        for key in properties
            .clone()
            .unwrap_or_else(|| console_table_keys(&item))
        {
            let slot = table
                .iter()
                .position(|(name, _)| *name == key)
                .unwrap_or_else(|| {
                    table.push((key.clone(), vec![String::new(); rows]));
                    table.len() - 1
                });
            if !primitive {
                if let Some(cell) = console_table_get(&item, &key) {
                    table[slot].1[row] = console_table_cell(&cell);
                }
            }
        }
    }
    // JS objects list canonical integer keys first, in ascending order.
    let is_index = |key: &str| {
        key.parse::<u32>()
            .is_ok_and(|n| n.to_string() == key && n != u32::MAX)
    };
    table.sort_by_key(|(key, _)| {
        if is_index(key) {
            (0, key.parse::<u32>().unwrap_or(0))
        } else {
            (1, 0)
        }
    });
    let mut head = vec!["(index)".to_string()];
    let mut columns_out = vec![index_keys];
    for (key, cells) in table {
        head.push(key);
        columns_out.push(cells);
    }
    if has_primitives {
        head.push("Values".into());
        columns_out.push(primitives);
    }
    console_table_render(head, columns_out, rows)
}

/// Renders Node's box-drawing table from column titles and their cells.
fn console_table_render(head: Vec<String>, columns_out: Vec<Vec<String>>, rows: usize) -> String {
    let width = |text: &str| text.chars().count();
    let widths: Vec<usize> = head
        .iter()
        .zip(&columns_out)
        .map(|(title, cells)| {
            cells
                .iter()
                .map(|cell| width(cell))
                .chain([width(title)])
                .max()
                .unwrap_or(0)
        })
        .collect();
    let divider = |left: &str, middle: &str, right: &str| {
        let parts: Vec<String> = widths.iter().map(|w| "─".repeat(w + 2)).collect();
        format!("{left}{}{right}", parts.join(middle))
    };
    let render = |cells: Vec<&str>| {
        let mut line = String::from("│");
        for (cell, w) in cells.iter().zip(&widths) {
            line.push_str(&format!(" {cell}{} │", " ".repeat(w - width(cell))));
        }
        line
    };
    let mut lines = vec![
        divider("┌", "┬", "┐"),
        render(head.iter().map(String::as_str).collect()),
        divider("├", "┼", "┤"),
    ];
    for row in 0..rows {
        lines.push(render(
            columns_out
                .iter()
                .map(|column| column[row].as_str())
                .collect(),
        ));
    }
    lines.push(divider("└", "┴", "┘"));
    lines.join("\n")
}

/// `console.table(value, columns)`; `columns` may be null.
#[no_mangle]
pub extern "C" fn thaw_console_table_text(value: *mut Value, columns: *mut Value) -> *const c_char {
    let (value, columns) = (unsafe { &*value }, unsafe { columns.as_ref() });
    thaw_arena::owned_string(console_table_text(value, columns))
}

fn console_format(args: &[Value]) -> String {
    let bare = |value: &Value| match value {
        // A framed Error argument prints like a lone `console.log(error)`.
        Value::String(text) if is_error_frame_text(text.as_bytes()) => {
            CString::new(text.as_bytes())
                .ok()
                .map(|owned| to_str(unsafe { thaw_error_console_inspect(owned.as_ptr()) }))
                .unwrap_or_else(|| text.clone().into_string())
        }
        Value::String(text) if is_symbol_key_wire(text.as_bytes()) => symbol_text(text.as_bytes()),
        Value::String(text) => text.clone().into_string(),
        Value::Wtf8(bytes) => wtf8_to_string(bytes),
        other => inspect_json(other),
    };
    let Some(first) = args.first() else {
        return String::new();
    };
    let mut out = String::new();
    let mut next = 1;
    if let (Value::String(_) | Value::Wtf8(_), true) = (first, args.len() > 1) {
        let template = bare(first);
        let mut chars = template.chars().peekable();
        while let Some(c) = chars.next() {
            if c != '%' {
                out.push(c);
                continue;
            }
            let Some(&spec) = chars.peek() else {
                out.push('%');
                break;
            };
            if spec == '%' {
                chars.next();
                out.push('%');
                continue;
            }
            if next >= args.len() || !"sdifjoOc".contains(spec) {
                out.push('%');
                continue;
            }
            chars.next();
            let arg = &args[next];
            next += 1;
            let number = |arg: &Value| match arg {
                Value::Number(n) => n.as_f64().unwrap_or(f64::NAN),
                Value::String(s) => s.trim().parse().unwrap_or(f64::NAN),
                Value::Bool(b) => *b as u8 as f64,
                Value::Null => 0.0,
                _ => f64::NAN,
            };
            match spec {
                's' => out.push_str(&match arg {
                    Value::Array(_) | Value::Object(_) => crate::inspect::inspect(
                        &inspect_node(arg, &mut Vec::new()),
                        &crate::inspect::InspectOptions {
                            depth: Some(0),
                            ..Default::default()
                        },
                    ),
                    other => bare(other),
                }),
                'd' | 'i' if matches!(arg, Value::BigInt(_)) => out.push_str(&bare(arg)),
                'd' => out.push_str(&inspect_json(&number_value(number(arg)))),
                'i' | 'f' => {
                    let text = bare(arg);
                    let parsed = if spec == 'i' {
                        let t = text.trim_start();
                        let end = t
                            .char_indices()
                            .find(|&(i, c)| {
                                !(c.is_ascii_digit() || (i == 0 && (c == '-' || c == '+')))
                            })
                            .map_or(t.len(), |(i, _)| i);
                        t[..end].parse::<f64>().unwrap_or(f64::NAN)
                    } else {
                        let t = text.trim_start();
                        (0..=t.len())
                            .rev()
                            .filter(|&i| t.is_char_boundary(i))
                            .find_map(|i| t[..i].parse::<f64>().ok())
                            .unwrap_or(f64::NAN)
                    };
                    out.push_str(&inspect_json(&number_value(parsed)));
                }
                'j' => {
                    let mut bytes = Vec::new();
                    write_json_value(arg, &mut bytes, None, 0);
                    out.push_str(&String::from_utf8_lossy(&bytes));
                }
                'O' => out.push_str(&inspect_json(arg)),
                // `%o`: `{ showHidden: true, showProxy: true, depth: 4 }`.
                'o' => out.push_str(&crate::inspect::inspect(
                    &inspect_node(arg, &mut Vec::new()),
                    &crate::inspect::InspectOptions {
                        depth: Some(4),
                        show_hidden: true,
                        ..Default::default()
                    },
                )),
                _ => {}
            }
        }
    } else {
        out = bare(first);
    }
    for arg in &args[next..] {
        out.push(' ');
        out.push_str(&bare(arg));
    }
    out
}

/// Decodes WTF-8 bytes to UTF-16 code units, preserving lone surrogates
/// (a compact copy of the runtime codec -- `thaw-std` cannot reach
/// `thaw-runtime`'s private helpers).
/// `utf16_length` of a `Value::String`, without scanning a long one again.
fn text_length(text: &Text) -> usize {
    match text.units(wtf8_decode_utf16) {
        Some(units) => units.len(),
        None => text.len(),
    }
}

fn utf16_length(bytes: &[u8]) -> usize {
    // ASCII has one unit a byte: nothing to decode or allocate
    if bytes.is_ascii() {
        bytes.len()
    } else {
        wtf8_decode_utf16(bytes).len()
    }
}

fn wtf8_decode_utf16(bytes: &[u8]) -> Vec<u16> {
    let continuation = |byte: u8| byte & 0xC0 == 0x80;
    let mut units = Vec::with_capacity(bytes.len());
    let mut index = 0;
    while index < bytes.len() {
        let first = bytes[index];
        let (width, code) = if first < 0x80 {
            (1, u32::from(first))
        } else if (0xC2..=0xDF).contains(&first)
            && index + 1 < bytes.len()
            && continuation(bytes[index + 1])
        {
            (
                2,
                ((u32::from(first) & 0x1F) << 6) | (u32::from(bytes[index + 1]) & 0x3F),
            )
        } else if (0xE0..=0xEF).contains(&first)
            && index + 2 < bytes.len()
            && continuation(bytes[index + 1])
            && continuation(bytes[index + 2])
        {
            (
                3,
                ((u32::from(first) & 0x0F) << 12)
                    | ((u32::from(bytes[index + 1]) & 0x3F) << 6)
                    | (u32::from(bytes[index + 2]) & 0x3F),
            )
        } else if (0xF0..=0xF4).contains(&first)
            && index + 3 < bytes.len()
            && continuation(bytes[index + 1])
            && continuation(bytes[index + 2])
            && continuation(bytes[index + 3])
        {
            (
                4,
                ((u32::from(first) & 0x07) << 18)
                    | ((u32::from(bytes[index + 1]) & 0x3F) << 12)
                    | ((u32::from(bytes[index + 2]) & 0x3F) << 6)
                    | (u32::from(bytes[index + 3]) & 0x3F),
            )
        } else {
            units.push(0xFFFD);
            index += 1;
            continue;
        };
        if width == 4 && (0x10000..=0x10FFFF).contains(&code) {
            let code = code - 0x10000;
            units.push(0xD800 + (code >> 10) as u16);
            units.push(0xDC00 + (code & 0x3FF) as u16);
        } else {
            units.push(code as u16);
        }
        index += width;
    }
    units
}

/// Writes `bytes` (WTF-8) as a JSON string literal, escaping a lone
/// surrogate as `\uXXXX` -- which `serde_json` cannot, since it only
/// handles valid UTF-8.
fn write_json_string(bytes: &[u8], out: &mut Vec<u8>) {
    out.push(b'"');
    // Valid UTF-8 has no lone surrogate and its astral characters are already their own bytes, so only ", \\ and
    // control characters change: copy the runs between them as they are.
    if std::str::from_utf8(bytes).is_ok() {
        let mut start = 0;
        for (index, &byte) in bytes.iter().enumerate() {
            if byte >= 0x20 && byte != b'"' && byte != b'\\' {
                continue;
            }
            out.extend_from_slice(&bytes[start..index]);
            start = index + 1;
            match byte {
                b'"' => out.extend_from_slice(b"\\\""),
                b'\\' => out.extend_from_slice(b"\\\\"),
                0x08 => out.extend_from_slice(b"\\b"),
                0x0C => out.extend_from_slice(b"\\f"),
                b'\n' => out.extend_from_slice(b"\\n"),
                b'\r' => out.extend_from_slice(b"\\r"),
                b'\t' => out.extend_from_slice(b"\\t"),
                _ => out.extend_from_slice(format!("\\u{byte:04x}").as_bytes()),
            }
        }
        out.extend_from_slice(&bytes[start..]);
        out.push(b'"');
        return;
    }
    let units = wtf8_decode_utf16(bytes);
    let mut index = 0;
    while index < units.len() {
        let unit = units[index];
        match unit {
            0x22 => out.extend_from_slice(b"\\\""),
            0x5C => out.extend_from_slice(b"\\\\"),
            0x08 => out.extend_from_slice(b"\\b"),
            0x0C => out.extend_from_slice(b"\\f"),
            0x0A => out.extend_from_slice(b"\\n"),
            0x0D => out.extend_from_slice(b"\\r"),
            0x09 => out.extend_from_slice(b"\\t"),
            0x00..=0x1F => {
                out.extend_from_slice(format!("\\u{unit:04x}").as_bytes());
            }
            0xD800..=0xDBFF
                if index + 1 < units.len() && (0xDC00..=0xDFFF).contains(&units[index + 1]) =>
            {
                let code = 0x10000
                    + ((u32::from(unit) - 0xD800) << 10)
                    + (u32::from(units[index + 1]) - 0xDC00);
                let mut buffer = [0u8; 4];
                let text = char::from_u32(code)
                    .expect("astral code point")
                    .encode_utf8(&mut buffer);
                out.extend_from_slice(text.as_bytes());
                index += 2;
                continue;
            }
            0xD800..=0xDFFF => {
                out.extend_from_slice(format!("\\u{unit:04x}").as_bytes());
            }
            _ => {
                let mut buffer = [0u8; 4];
                let text = char::from_u32(u32::from(unit))
                    .expect("BMP code unit")
                    .encode_utf8(&mut buffer);
                out.extend_from_slice(text.as_bytes());
            }
        }
        index += 1;
    }
    out.push(b'"');
}

fn write_json_indent(out: &mut Vec<u8>, indent: &[u8], depth: usize) {
    out.push(b'\n');
    for _ in 0..depth {
        out.extend_from_slice(indent);
    }
}

/// `Number::toString` of a finite double (ECMA-262 7.1.12.1): the shortest round-trip digits laid out as plain
/// digits for 1e-6 <= |x| < 1e21 and in `d.ddde+x` form outside it. (serde prints `1.2345678901234568e20`.)
fn js_number_text(value: f64) -> String {
    if value == 0.0 {
        return "0".into();
    }
    let sign = if value < 0.0 { "-" } else { "" };
    let scientific = format!("{:e}", value.abs());
    let (mantissa, exponent) = scientific.split_once('e').unwrap_or((&scientific, "0"));
    let digits: String = mantissa.chars().filter(|c| *c != '.').collect();
    let exponent: i32 = exponent.parse().unwrap_or(0);
    // k significant digits, the decimal point n places after the first digit
    let (k, n) = (digits.len() as i32, exponent + 1);
    let body = if k <= n && n <= 21 {
        format!("{digits}{}", "0".repeat((n - k) as usize))
    } else if 0 < n && n <= 21 {
        format!("{}.{}", &digits[..n as usize], &digits[n as usize..])
    } else if -6 < n && n <= 0 {
        format!("0.{}{digits}", "0".repeat((-n) as usize))
    } else {
        let sign_e = if n - 1 < 0 { '-' } else { '+' };
        let magnitude = (n - 1).abs();
        if k == 1 {
            format!("{digits}e{sign_e}{magnitude}")
        } else {
            format!("{}.{}e{sign_e}{magnitude}", &digits[..1], &digits[1..])
        }
    };
    format!("{sign}{body}")
}

/// Serializes a `Value` directly (bypassing `serde_json`, which cannot
/// represent a lone surrogate) to JSON text.
fn write_json_value(value: &Value, out: &mut Vec<u8>, indent: Option<&[u8]>, depth: usize) {
    let Some(_ancestor) = stringify_ancestor(value) else {
        out.extend_from_slice(b"null");
        return;
    };
    match value {
        Value::Null => out.extend_from_slice(b"null"),
        Value::Bool(true) => out.extend_from_slice(b"true"),
        Value::Bool(false) => out.extend_from_slice(b"false"),
        Value::BigInt(_) => {
            // The public stringify caller reads this through the existing
            // host-error branch, which preserves the distinct TypeError
            // message rather than reporting a circular structure.
            set_host_error("\u{1}TypeError\u{1}Do not know how to serialize a BigInt".into());
            out.extend_from_slice(b"null");
        }
        Value::Number(number) => {
            // A JSON number with an exponent (`-2e3`) parses to an `f64`;
            // Node's `JSON.stringify` writes an integral value without a
            // trailing `.0`, so normalize within the exact-integer range.
            if let Some(value) = number.as_f64() {
                if value.is_finite() && value.fract() == 0.0 && value.abs() < 1e15 {
                    out.extend_from_slice(format!("{}", value as i64).as_bytes());
                    return;
                }
            }
            // a float prints as `Number::toString` does (digits up to 1e21, `1e+21` after), not in serde's form
            match number.as_f64().filter(|_| number.is_f64()) {
                Some(float) if float.is_finite() => {
                    out.extend_from_slice(js_number_text(float).as_bytes())
                }
                _ => out.extend_from_slice(number.to_string().as_bytes()),
            }
        }
        Value::String(text) => write_json_string(text.as_bytes(), out),
        Value::Wtf8(bytes) => write_json_string(bytes, out),
        Value::Bytes(bytes) => bytes_to_json_text(bytes, out),
        Value::Array(items) => {
            let items = shared_array_ref(items);
            if items.is_empty() {
                out.extend_from_slice(b"[]");
                return;
            }
            out.push(b'[');
            for (index, item) in items.iter().enumerate() {
                if index > 0 {
                    out.push(b',');
                }
                if let Some(indent) = indent {
                    write_json_indent(out, indent, depth + 1);
                }
                write_json_value(item, out, indent, depth + 1);
            }
            if let Some(indent) = indent {
                write_json_indent(out, indent, depth);
            }
            out.push(b']');
        }
        Value::Object(fields) => {
            let fields = unsafe { &*fields.get() };
            if fields.is_empty() {
                out.extend_from_slice(b"{}");
                return;
            }
            out.push(b'{');
            for (index, (key, value)) in fields.iter().enumerate() {
                if index > 0 {
                    out.push(b',');
                }
                if let Some(indent) = indent {
                    write_json_indent(out, indent, depth + 1);
                }
                write_json_string(key, out);
                out.push(b':');
                if indent.is_some() {
                    out.push(b' ');
                }
                write_json_value(value, out, indent, depth + 1);
            }
            if let Some(indent) = indent {
                write_json_indent(out, indent, depth);
            }
            out.push(b'}');
        }
        Value::Host(lease) => {
            // thaw-js: a user-facing stringify writes the live value's JSON text (query 34); only the
            // argument serializer (`thaw_json_stringify_tjs`) keeps the handle marker (query 8).
            let query = if engine_is_thaw_js() && !DATE_WIRE.with(Cell::get) {
                34
            } else {
                8
            };
            if let Some(serialized) = host_query(lease, query) {
                // The host serializes compactly; re-indent through the native writer.
                match JsonParser::new(serialized.as_bytes())
                    .parse()
                    .filter(|_| indent.is_some())
                {
                    Some(parsed) => write_json_value(&parsed, out, indent, depth),
                    None => out.extend_from_slice(serialized.as_bytes()),
                }
            } else {
                // The host reports only "circular reference"; word it like V8 does.
                let circular = HOST_ERROR.with(|error| {
                    error
                        .borrow()
                        .as_deref()
                        .is_some_and(|text| text.contains("circular reference"))
                });
                if circular {
                    let reported = HOST_ERROR.with(|error| error.borrow_mut().take());
                    let message = host_circle_message(lease)
                        .map(|message| format!("\u{1}TypeError\u{1}{message}"));
                    HOST_ERROR.with(|error| *error.borrow_mut() = message.or(reported));
                }
                out.extend_from_slice(b"null");
            }
        }
    }
}

fn stringify_value(value: &Value, indent: &[u8]) -> *const c_char {
    // Serialized directly rather than through `serde_json`, so a
    // `Value::Wtf8` string keeps its lone surrogate as a `\uXXXX` escape.
    let indent = if indent.is_empty() {
        None
    } else {
        Some(indent)
    };
    if STRINGIFY_ERROR.with(Cell::get) {
        return stringify_cycle_error();
    }
    let mut output = Vec::new();
    write_json_value(value, &mut output, indent, 0);
    if STRINGIFY_ERROR.with(Cell::get) {
        return stringify_cycle_error();
    }
    CString::new(output).unwrap_or_default().into_raw()
}

fn stringify_with_indent(value: *mut Value, indent: &[u8]) -> *const c_char {
    begin_stringify();
    let value = unsafe { &*value };
    if is_napi_undefined(value) {
        return top_level_undefined_string();
    }
    stringify_value(&ordered_json_omitting_undefined(value), indent)
}

fn string_array(array: *const u8, presence: *const u8) -> Vec<Vec<u8>> {
    if array.is_null() {
        return Vec::new();
    }
    let length = unsafe { (array as *const i64).read() }.max(0) as usize;
    let mut keys = Vec::new();
    for index in 0..length {
        if !native_array_slot_present(presence, index) {
            continue;
        }
        let key = unsafe { (array.add(8 + index * 8) as *const *const c_char).read() };
        let key = to_key(key);
        if !keys.contains(&key) {
            keys.push(key);
        }
    }
    keys
}

fn stringify_with_keys(
    value: *mut Value,
    keys: *const u8,
    presence: *const u8,
    indent: &[u8],
) -> *const c_char {
    begin_stringify();
    let value = unsafe { &*value };
    if is_napi_undefined(value) {
        return top_level_undefined_string();
    }
    let keys = string_array(keys, presence);
    stringify_value(&filtered_json_omitting_undefined(value, &keys), indent)
}

#[no_mangle]
pub extern "C" fn thaw_json_stringify_number_space(value: *mut Value, space: f64) -> *const c_char {
    let width = space.trunc().clamp(0.0, 10.0) as usize;
    stringify_with_indent(value, &vec![b' '; width])
}

#[no_mangle]
pub extern "C" fn thaw_json_stringify_string_space(
    value: *mut Value,
    space: *const c_char,
) -> *const c_char {
    let indent = wtf8_encode_utf16(
        &wtf8_decode_utf16(unsafe { CStr::from_ptr(space) }.to_bytes())
            .into_iter()
            .take(10)
            .collect::<Vec<_>>(),
    );
    stringify_with_indent(value, &indent)
}

#[no_mangle]
pub extern "C" fn thaw_json_stringify_keys(
    value: *mut Value,
    keys: *const u8,
    presence: *const u8,
) -> *const c_char {
    stringify_with_keys(value, keys, presence, &[])
}

#[no_mangle]
pub extern "C" fn thaw_json_stringify_keys_number_space(
    value: *mut Value,
    keys: *const u8,
    presence: *const u8,
    space: f64,
) -> *const c_char {
    let width = space.trunc().clamp(0.0, 10.0) as usize;
    stringify_with_keys(value, keys, presence, &vec![b' '; width])
}

#[no_mangle]
pub extern "C" fn thaw_json_stringify_keys_string_space(
    value: *mut Value,
    keys: *const u8,
    presence: *const u8,
    space: *const c_char,
) -> *const c_char {
    let indent = wtf8_encode_utf16(
        &wtf8_decode_utf16(unsafe { CStr::from_ptr(space) }.to_bytes())
            .into_iter()
            .take(10)
            .collect::<Vec<_>>(),
    );
    stringify_with_keys(value, keys, presence, &indent)
}

/// A handle on a container element, sharing its cell when it has one. A host or napi-undefined one gets its own: a
/// later write through the handle (`thaw_json_get_mut`) replaces it in place.
#[track_caller]
fn share_element(slot: &Slot) -> *mut Value {
    match slot {
        Slot::Cell(cell) if !matches!(**cell, Value::Host(_)) && !is_napi_undefined(cell) => {
            if thaw_arena::reclaim_armed() {
                return lend(cell);
            }
            JSON_BOXES_CREATED.with(|c| c.set(c.get() + 1));
            adopt(cell.clone())
        }
        _ => leak((**slot).clone()),
    }
}

const RECENT_LENT: usize = 8192;

thread_local! {
    // Addresses known to be in `LENT_CELLS`, so a repeat read of an element costs one load instead of a hash probe.
    // The reset clears an entry before the table drops its cell.
    static RECENTLY_LENT: [Cell<usize>; RECENT_LENT] = const { [const { Cell::new(0) }; RECENT_LENT] };
}

fn recent_slot(address: usize) -> usize {
    (address >> 4) & (RECENT_LENT - 1)
}

/// A handle that costs nothing to drop: `thaw_json_destroy` ignores it.
fn lend(cell: &Rc<Value>) -> *mut Value {
    let raw = Rc::as_ptr(cell).cast_mut();
    if RECENTLY_LENT.with(|recent| recent[recent_slot(raw as usize)].get() == raw as usize) {
        return raw;
    }
    let new = LENT_CELLS.with(|lent| match lent.borrow_mut().entry(raw as usize) {
        std::collections::hash_map::Entry::Occupied(_) => false,
        std::collections::hash_map::Entry::Vacant(entry) => {
            entry.insert(cell.clone());
            true
        }
    });
    RECENTLY_LENT.with(|recent| recent[recent_slot(raw as usize)].set(raw as usize));
    if new {
        // the cell can outlive its container until a reset, so it has to bring one closer
        thaw_arena::note_external_bytes(64);
        wait_as_json_root(raw);
    }
    raw
}

fn is_lent(value: *const Value) -> bool {
    let address = value as usize;
    RECENTLY_LENT.with(|recent| recent[recent_slot(address)].get() == address)
        || LENT_CELLS.with(|lent| lent.borrow().contains_key(&address))
}

/// Takes the table's reference back, if it holds one.
fn unlend(address: usize) -> Option<Rc<Value>> {
    RECENTLY_LENT.with(|recent| {
        let slot = &recent[recent_slot(address)];
        if slot.get() == address {
            slot.set(0);
        }
    });
    LENT_CELLS.with(|lent| lent.borrow_mut().remove(&address))
}

/// `thaw_json_get` for a literal ASCII key that is neither `length` nor an index, with the call site's own cache.
///
/// # Safety
/// `value` and `key` as for `thaw_json_get`; `cache` is a zeroed-once global used only with this `key`.
#[no_mangle]
pub unsafe extern "C" fn thaw_json_get_cached(
    value: *mut Value,
    key: *const c_char,
    cache: *const std::sync::atomic::AtomicU64,
) -> *mut Value {
    let object = unsafe { &*value };
    if let Value::Object(fields) = object {
        if !is_branded_wrapper(object) {
            if let Some(found) = shared_object_ref(fields).get_cached(key, unsafe { &*cache }) {
                return track_typed_decode_child(share_element(found));
            }
        }
    }
    thaw_json_get(value, key)
}

#[no_mangle]
pub extern "C" fn thaw_json_get(value: *mut Value, key: *const c_char) -> *mut Value {
    let value = unsafe { &*value };
    // ASCII is canonical as it stands (see `canonical_key`): read it where it is
    let bytes = unsafe { CStr::from_ptr(key) }.to_bytes();
    let key = if bytes.is_ascii() {
        std::borrow::Cow::Borrowed(bytes)
    } else {
        std::borrow::Cow::Owned(canonical_key(bytes))
    };
    let key: &[u8] = &key;
    if let Value::Host(lease) = value {
        return track_typed_decode_child(leak(host_get_property(lease, key)));
    }
    // An own field of an ordinary object. Every special case below is for a string (a framed Error is one), a byte
    // view, a branded wrapper, or a `length` / index key.
    if let Value::Object(fields) = value {
        if key != b"length"
            && !key.first().is_some_and(u8::is_ascii_digit)
            && !is_branded_wrapper(value)
        {
            if let Some(found) = shared_object_ref(fields).get(key) {
                return track_typed_decode_child(share_element(found));
            }
        }
    }
    // `symbol.description` of a Symbol held in `any` (its wire text).
    if let Value::String(text) = value {
        if key == b"description" && is_symbol_key_wire(text.as_bytes()) {
            let description =
                symbol_description(text.as_bytes()).map_or_else(napi_undefined_value, utf8_or_wtf8);
            return track_typed_decode_child(leak(description));
        }
    }
    if let Value::Bytes(bytes) = value {
        match key {
            b"byteLength" => {
                return track_typed_decode_child(leak(number_value(
                    (bytes.len() * bytes.width()) as f64,
                )))
            }
            // ArrayBuffer members of a native store (fixed length, never growable here).
            b"resizable" if bytes.kind() == 1 => {
                let resizable = unsafe { thaw_bytes_console_info(bytes.record, 4.0) } != 0.0;
                return track_typed_decode_child(leak(Value::Bool(resizable)));
            }
            b"maxByteLength" if bytes.kind() == 1 => {
                let max = unsafe { thaw_bytes_console_info(bytes.record, 5.0) };
                return track_typed_decode_child(leak(number_value(max)));
            }
            b"detached" if bytes.kind() == 1 => {
                let detached = unsafe { thaw_bytes_console_info(bytes.record, 2.0) } != 0.0;
                return track_typed_decode_child(leak(Value::Bool(detached)));
            }
            b"byteOffset" if matches!(bytes.kind(), 0 | 2 | 3) => {
                let offset = unsafe { thaw_bytes_byte_offset(bytes.record) };
                return track_typed_decode_child(leak(number_value(offset)));
            }
            // `view.buffer`: the ArrayBuffer over the same store (so `new DataView(buf.buffer, ...)` aliases it).
            b"buffer" if matches!(bytes.kind(), 0 | 2 | 3) => {
                let record = unsafe { thaw_bytes_buffer(bytes.record) };
                if !record.is_null() {
                    return track_typed_decode_child(leak(Value::Bytes(Rc::new(BytesRef {
                        record,
                        _root: thaw_arena::ArenaRoot::new(record as usize),
                        typed: 0,
                    }))));
                }
            }
            // The legacy wrapper fields.
            // `.data` is the same view, so a decode into a byte buffer aliases it.
            b"data" => return track_typed_decode_child(leak(value.clone())),
            b"type" => return track_typed_decode_child(leak(Value::String("Buffer".into()))),
            _ => {}
        }
    }
    if let Some(error) = error_ref(value) {
        return track_typed_decode_child(leak(error_prop_value(error, key)));
    }
    // the key is converted only for a wrapper: a plain field read allocates nothing for it
    if is_branded_wrapper(value) {
        if let Some(result) = regexp_wrapper_property(value, &wtf8_to_string(key)) {
            return track_typed_decode_child(leak(result));
        }
    }
    if key == b"size" {
        if let Some(result) = map_or_set_wrapper_size(value) {
            return track_typed_decode_child(leak(result));
        }
    }
    // `.length` on a JSON array (or a Buffer-shaped object, `{"type":
    // "Buffer","data":[...]}` -- see `json_array_or_buffer_data`'s own
    // doc comment for why a real Buffer crossing into a native callback
    // takes this shape) is a built-in, not a data field -- handled here
    // rather than via a dedicated HIR node/lowering rule, since a
    // dynamically-typed `Json` value's runtime kind isn't known until
    // now. `serde_json::Value::get` only matches string keys against
    // objects, so without this a Buffer's `.length` would silently
    // resolve to `Null` (-> `0`)/`undefined` instead of its real byte
    // count (found via a real `fs.createReadStream(...).on('data', ...)`
    // callback with an untyped/`any` chunk parameter).
    // `.length` of a string value (a plain decoded `any` string) counts UTF-16 code units.
    // a Symbol travels as its wire text and has no `length`
    if key == b"length" && json_symbol_wire(value).is_none() {
        if let Value::String(text) = value {
            let units = utf16_length(text.as_bytes()) as u64;
            return track_typed_decode_child(leak(Value::Number(units.into())));
        }
        if let Value::Wtf8(bytes) = value {
            let units = utf16_length(bytes) as u64;
            return track_typed_decode_child(leak(Value::Number(units.into())));
        }
    }
    if let Some(unit) = array_index_key(key).and_then(|i| string_index_value(value, i as usize)) {
        return track_typed_decode_child(leak(unit));
    }
    // a byte view answers without copying itself into an array first
    if let Value::Bytes(bytes) = value {
        let result = if key == b"length" {
            Value::Number((bytes.len() as u64).into())
        } else if let Some(index) = array_index_key(key) {
            let index = index as usize;
            let elem = match bytes.typed {
                0 => bytes.bytes().get(index).map(|&byte| Ok(f64::from(byte))),
                _ if index < bytes.len() => bytes.typed_elem(index),
                _ => None,
            };
            match elem {
                Some(Ok(number)) => number_value(number),
                Some(Err(digits)) => Value::BigInt(digits),
                None => napi_undefined_value(),
            }
        } else {
            json_get_with_prototype(value, key)
        };
        return track_typed_decode_child(leak(result));
    }
    let result = match json_array_or_buffer_data(value) {
        Some(items) if key == b"length" => Value::Number((items.len() as u64).into()),
        Some(_)
            if matches!(value, Value::Array(items) if array_index_key(key)
            .is_some_and(|index| !array_has_index(items, index as usize))) =>
        {
            json_get_with_prototype(value, key)
        }
        Some(items) if array_index_key(key).is_some() => items
            .get(array_index_key(key).unwrap() as usize)
            .map(|slot| (**slot).clone())
            .unwrap_or_else(napi_undefined_value),
        _ => json_get_with_prototype(value, key),
    };
    track_typed_decode_child(leak(result))
}

/// `object[key]` with prototype-chain lookup: own field, else walk the
/// prototypes recorded by `Object.create`/`Object.setPrototypeOf`
/// (`PROTOTYPES`), stopping at a missing/null prototype or a depth cap
/// (cycle guard). Returns `undefined` when not found. An inherited *getter*
/// isn't modelled (the prototype stores plain values).
fn json_get_with_prototype(value: &Value, key: &[u8]) -> Value {
    if let Some(found) = value.as_object().and_then(|fields| fields.get(key)) {
        return (**found).clone();
    }
    let mut current = value.clone();
    let mut seen = HashSet::new();
    loop {
        if let Some(found) = current.as_object().and_then(|fields| fields.get(key)) {
            return (**found).clone();
        }
        if let (Value::Array(items), Some(index)) = (&current, array_index_key(key)) {
            if array_has_index(items, index as usize) {
                return (*shared_array_ref(items)[index as usize]).clone();
            }
        }
        let Some(identity) = object_identity_key(&current) else {
            break;
        };
        if !seen.insert(identity) {
            break;
        }
        let Some(prototype) = PROTOTYPES.with(|table| table.borrow().get(&identity).cloned())
        else {
            break;
        };
        current = prototype;
        if matches!(current, Value::Null) {
            break;
        }
    }
    napi_undefined_value()
}

/// `key in object` with prototype-chain lookup (the `HasProperty` used by
/// `in`), unlike `thaw_json_has_own` (`hasOwnProperty`). Own-ness of a key
/// on one link of the chain is `json_has_own_value` (so an array's
/// `length`/index keys count, matching `thaw_json_has_own`).
#[no_mangle]
pub extern "C" fn thaw_json_has(value: *mut Value, key: *const c_char) -> u8 {
    let key = to_key(key);
    let value = unsafe { &*value };
    if let Value::Host(lease) = value {
        return u8::from(host_property_predicate(lease, &key, 0));
    }
    if let Some(error) = error_ref(value) {
        // Framed Errors bypass the ordinary Json prototype walk.
        return u8::from(
            error_has_prop(error, &key)
                || matches!(
                    key.as_slice(),
                    b"name"
                        | b"constructor"
                        | b"__defineGetter__"
                        | b"__defineSetter__"
                        | b"hasOwnProperty"
                        | b"__lookupGetter__"
                        | b"__lookupSetter__"
                        | b"isPrototypeOf"
                        | b"propertyIsEnumerable"
                        | b"toLocaleString"
                        | b"toString"
                        | b"valueOf"
                        | b"__proto__"
                ),
        );
    }
    let mut current = value.clone();
    let mut seen = HashSet::new();
    loop {
        if json_has_own_value(&current, &key) {
            return 1;
        }
        let Some(identity) = object_identity_key(&current) else {
            return 0;
        };
        if !seen.insert(identity) {
            return 0;
        }
        let Some(prototype) = PROTOTYPES.with(|table| table.borrow().get(&identity).cloned())
        else {
            return 0;
        };
        current = prototype;
        if matches!(current, Value::Null) {
            return 0;
        }
    }
}

/// Own-key check for one link of a prototype chain: object fields, plus an
/// array's `length`/in-range index keys (the same set `thaw_json_has_own`
/// reports).
fn json_has_own_value(value: &Value, key: &[u8]) -> bool {
    match value {
        Value::Object(fields) => shared_object_ref(fields).contains_key(key),
        Value::Array(_) if key == b"length".as_slice() => true,
        Value::Array(items) => {
            array_index_key(key).is_some_and(|index| array_has_index(items, index as usize))
        }
        _ => false,
    }
}

/// Takes one field while consuming a temporary JSON object.
///
/// # Safety
///
/// `value` must be a pointer returned by this module and must not be used again.
#[no_mangle]
pub unsafe extern "C" fn thaw_json_take(value: *mut Value, key: *const c_char) -> *mut Value {
    if exception_json_root_is_pinned(value) {
        let result = unsafe { value.as_ref() }
            .and_then(|value| value.as_object())
            .and_then(|fields| {
                fields
                    .get(to_key(key).as_slice())
                    .cloned()
                    .map(Slot::into_value)
            })
            .unwrap_or_else(napi_undefined_value);
        unsafe { thaw_json_destroy(value) };
        return thaw_json_track_arena_owned_root(leak(result));
    }
    let value = unsafe { consume_owned_json_value(value) };
    let result = value
        .as_object_mut()
        .and_then(|mut fields| {
            fields
                .shift_remove(to_key(key).as_slice())
                .map(Slot::into_value)
        })
        .unwrap_or_else(napi_undefined_value);
    thaw_json_track_arena_owned_root(leak(result))
}

/// `s[i]` of a string held in `any`: the i-th UTF-16 code unit. `None` for anything else,
/// including the wire texts of symbols and errors.
fn string_index_value(value: &Value, index: usize) -> Option<Value> {
    let bytes = match value {
        Value::String(text) => text.as_bytes(),
        Value::Wtf8(bytes) => bytes,
        _ => return None,
    };
    if is_symbol_key_wire(bytes) || error_ref(value).is_some() {
        return None;
    }
    let unit = match value {
        Value::String(text) => match text.units(wtf8_decode_utf16) {
            Some(units) => *units.get(index)?,
            None => u16::from(*bytes.get(index)?),
        },
        _ => *wtf8_decode_utf16(bytes).get(index)?,
    };
    Some(utf8_or_wtf8(wtf8_encode_utf16(&[unit])))
}

#[no_mangle]
pub extern "C" fn thaw_json_index(value: *mut Value, index: f64, key: *const c_char) -> *mut Value {
    let value = unsafe { &*value };
    // a compiled `value[index]` passes no key: only an object or a host value needs the text of the index
    let key = || {
        if key.is_null() {
            js_number_text(index).into_bytes()
        } else {
            to_key(key)
        }
    };
    if let Value::Host(lease) = value {
        return track_typed_decode_child(leak(host_get_property(lease, &key())));
    }
    let valid_index =
        index.is_finite() && index >= 0.0 && index <= (u32::MAX - 1) as f64 && index.fract() == 0.0;
    if let Value::Array(items) = value {
        if valid_index && array_has_index(items, index as usize) {
            if let Some(found) = shared_array_ref(items).get(index as usize) {
                return track_typed_decode_child(share_element(found));
            }
        }
    }
    let result = match value {
        // A Buffer-shaped object (`{"type":"Buffer","data":[...]}`)
        // indexed numerically -- see `json_array_or_buffer_data`'s own
        // doc comment. Only wins when the object is genuinely
        // Buffer-shaped: an ordinary object with an unrelated
        // numeric-string key (`{"0": "one", ...}`, a real pattern this
        // same function already serves) falls through to the plain key
        // lookup below untouched.
        Value::Bytes(bytes) if valid_index && bytes.typed != 0 => {
            bytes.typed_elem(index as usize).map(|elem| match elem {
                Ok(n) => number_value(n),
                Err(digits) => Value::BigInt(digits),
            })
        }
        Value::Bytes(bytes) if valid_index => bytes
            .bytes()
            .get(index as usize)
            .map(|&byte| number_value(f64::from(byte))),
        Value::Object(_) if valid_index && json_array_or_buffer_data(value).is_some() => {
            json_array_or_buffer_data(value)
                .and_then(|items| items.get(index as usize).map(|slot| (**slot).clone()))
        }
        Value::Object(fields) => shared_object_ref(fields)
            .get(key().as_slice())
            .map(|slot| (**slot).clone()),
        _ if valid_index => string_index_value(value, index as usize),
        _ => None,
    }
    .unwrap_or_else(napi_undefined_value);
    track_typed_decode_child(leak(result))
}

#[no_mangle]
/// # Safety
///
/// `array` and `value` must be null or point to valid JSON values.
pub unsafe extern "C" fn thaw_json_index_set(
    array: *mut Value,
    index: f64,
    key: *const c_char,
    value: *mut Value,
) -> *mut Value {
    if let Some(Value::Host(lease)) = unsafe { array.as_ref() } {
        let key = if key.is_null() {
            index.to_string().into_bytes()
        } else {
            to_key(key)
        };
        if let Some(value_ref) = unsafe { value.as_ref() } {
            host_set_property(lease, &key, value_ref);
        }
        return value;
    }
    if !object_writable(array, &to_key(key)) {
        return value;
    }
    let stored = value;
    if let (Some(container), Some(value)) = (unsafe { array.as_mut() }, unsafe { value.as_ref() }) {
        // A Buffer-shaped wrapper is a byte array: an index write goes into
        // its `data`, mirroring `thaw_json_index`'s Buffer arm. Non-index keys
        // fall through to the ordinary key insert, as the read path does.
        if index.is_finite()
            && index >= 0.0
            && index <= (u32::MAX - 1) as f64
            && index.fract() == 0.0
            && buffer_shape_legacy(container) == 1
        {
            json_buffer_index_store(container, index, value);
            return stored;
        }
        if matches!(container, Value::Bytes(_)) {
            return stored;
        }
        match container {
            Value::Array(items)
                if index.is_finite()
                    && index >= 0.0
                    && index <= (u32::MAX - 1) as f64
                    && index.fract() == 0.0 =>
            {
                let index = index as usize;
                let old_len = shared_array_ref(items).len();
                if old_len < index {
                    mark_array_holes(items, old_len..index);
                }
                mark_array_present(items, index);
                let mut items = shared_array_ref_mut(items);
                if items.len() <= index {
                    // A write past the end leaves the intermediate slots as
                    // real JS array *holes*, which read back as `undefined`
                    // (not `null`); `JSON.stringify` still emits them as
                    // `null` via `ordered_json_omitting_undefined`.
                    items.resize(index + 1, (napi_undefined_value()).into());
                }
                items[index] = (value.clone()).into();
            }
            Value::Object(fields) => {
                shared_object_ref_mut(fields).insert(to_key(key), (value.clone()).into());
            }
            _ => {}
        }
    }
    value
}

/// The write twin of `thaw_json_index`'s Buffer arm: stores `value` as a
/// byte (`ToUint8`) into a Buffer-shaped wrapper's `data`. Out-of-range
/// indices are a no-op, like a typed array's. Callers have already checked
/// `container` is Buffer-shaped (`thaw_json_is_buffer_shape`) and `index`
/// is a valid array index.
fn json_buffer_index_store(container: &Value, index: f64, value: &Value) {
    if let Value::Bytes(bytes) = container {
        let number = json_to_number(value);
        if bytes.typed != 0 {
            bytes.typed_store(index as usize, number);
            return;
        }
        let byte = if number.is_finite() {
            number.trunc().rem_euclid(256.0) as u8
        } else {
            0
        };
        if let Some(slot) = bytes.bytes().get_mut(index as usize) {
            *slot = byte;
        }
        return;
    }
    let Value::Object(fields) = container else {
        return;
    };
    let Some(Value::Array(data)) = shared_object_ref(fields)
        .get(b"data".as_slice())
        .map(|v| &**v)
    else {
        return;
    };
    let number = json_to_number(value);
    let byte = if number.is_finite() {
        number.trunc().rem_euclid(256.0)
    } else {
        0.0
    };
    if let Some(slot) = shared_array_ref_mut(data).get_mut(index as usize) {
        *slot = (number_value(byte)).into();
    }
}

/// Like `thaw_json_get`, but returns a pointer *into* `value`'s own
/// storage instead of a clone -- for an assignment target's intermediate
/// container (`a.b.c = x` needs `a.b` to still be `a`'s own nested
/// object, not a disconnected copy, or the write never reaches `a`).
/// Auto-vivifies a missing/non-object field to a fresh empty object,
/// matching the permissive "degrade instead of abort" policy the rest of
/// this file follows -- real JS would throw assigning through `undefined`
/// here, but there's no exception channel wired to this dynamic-value
/// bridge yet (see this file's own module doc comment).
///
/// A newly-created field defaults to an empty *object*, not `Null` --
/// `.field` access always implies the caller is about to treat it as an
/// object (either another `.field`/computed-string-key step, which
/// re-vivifies through this same function, or the final property write,
/// whose native setter (`thaw_json_object_set_*`/`object_insert`) only
/// inserts into an already-`Value::Object` target and silently no-ops
/// otherwise -- by design, matching real JS assigning through a
/// primitive receiver). Only a chain ending in a *computed numeric*
/// index (`.a[0] = x` where `.a` doesn't exist yet) still needs `.a` to
/// become an array instead; `thaw_json_index_get_mut` re-vivifies an
/// object placeholder like this one into an array on its own, so this
/// only stays wrong for `.a[0] = x` written as the assignment's own
/// final step (no further chained access) -- left as a narrower,
/// unfixed edge case.
///
/// # Safety
/// `value` must be null or point to a valid, mutable JSON `Value`.
#[no_mangle]
pub unsafe extern "C" fn thaw_json_get_mut(value: *mut Value, key: *const c_char) -> *mut Value {
    let Some(value) = (unsafe { value.as_mut() }) else {
        return std::ptr::null_mut();
    };
    if !matches!(value, Value::Object(_)) || is_napi_undefined(value) {
        *value = Value::shared_object(Fields::new());
    }
    let Value::Object(fields) = value else {
        unreachable!()
    };
    &mut **shared_object_ref_mut(fields)
        .entry(to_key(key))
        .or_insert_with(|| (Value::shared_object(Fields::new())).into())
}

/// The array/computed-index counterpart to `thaw_json_get_mut`.
///
/// # Safety
/// `value` must be null or point to a valid, mutable JSON `Value`.
#[no_mangle]
pub unsafe extern "C" fn thaw_json_index_get_mut(value: *mut Value, index: f64) -> *mut Value {
    let Some(value) = (unsafe { value.as_mut() }) else {
        return std::ptr::null_mut();
    };
    if !index.is_finite() || index < 0.0 || index > (u32::MAX - 1) as f64 || index.fract() != 0.0 {
        return std::ptr::null_mut();
    }
    if !matches!(value, Value::Array(_)) {
        *value = Value::shared_array(Vec::new());
    }
    let Value::Array(items) = value else {
        unreachable!()
    };
    let index = index as usize;
    let old_len = shared_array_ref(items).len();
    if old_len < index {
        mark_array_holes(items, old_len..index);
    }
    mark_array_present(items, index);
    let mut items = shared_array_ref_mut(items);
    if items.len() <= index {
        // Intermediate slots are real JS array holes reading as
        // `undefined` (see `thaw_json_index_set`'s own comment).
        items.resize(index + 1, (napi_undefined_value()).into());
    }
    &mut *items[index]
}

/// `value[key]` for a plain object's own numeric field, or the `length` of an array or string, without boxing
/// it: NaN for everything else (absent, not a number, a wrapper or other receiver), and the caller takes the
/// general path.
/// A key passed with its byte length, or with `usize::MAX` for one to be measured.
///
/// # Safety
/// `key` must be a live native string, of `length` bytes unless that is `usize::MAX`.
unsafe fn key_bytes<'a>(key: *const c_char, length: usize) -> &'a [u8] {
    if length == usize::MAX {
        unsafe { CStr::from_ptr(key) }.to_bytes()
    } else {
        unsafe { std::slice::from_raw_parts(key.cast(), length) }
    }
}

#[no_mangle]
pub extern "C" fn thaw_json_own_number(
    value: *const Value,
    key: *const c_char,
    length: usize,
) -> f64 {
    // SAFETY: compiled code passes a native key, with its byte length when it is a literal.
    let bytes = unsafe { key_bytes(key, length) };
    let value = match unsafe { value.as_ref() } {
        Some(value @ Value::Object(_)) => value,
        Some(Value::Array(items)) if bytes == b"length" => {
            return shared_array_ref(items).len() as f64
        }
        // a leading control byte marks a symbol or another wire value, not a string
        Some(Value::String(text))
            if bytes == b"length" && text.as_bytes().first().is_none_or(|byte| *byte >= b' ') =>
        {
            return text_length(text) as f64;
        }
        _ => return f64::NAN,
    };
    // `thaw_json_get` answers these before it looks at fields
    if matches!(bytes, b"length" | b"size") || is_branded_wrapper(value) {
        return f64::NAN;
    }
    let canonical;
    let key = if bytes.is_ascii() {
        bytes
    } else {
        canonical = canonical_key(bytes);
        &canonical
    };
    let Some(fields) = value.as_object() else {
        return f64::NAN;
    };
    match fields.get(key).map(|v| &**v) {
        Some(field @ Value::Number(_)) => json_to_number(field),
        _ => f64::NAN,
    }
}

/// `value[index][key]` of an array, as `thaw_json_own_number` reads it from the element: NaN for everything
/// else.
#[no_mangle]
pub extern "C" fn thaw_json_element_number(
    value: *const Value,
    index: f64,
    key: *const c_char,
    length: usize,
) -> f64 {
    let Some(Value::Array(items)) = (unsafe { value.as_ref() }) else {
        return f64::NAN;
    };
    if !(index >= 0.0 && index.fract() == 0.0) {
        return f64::NAN;
    }
    // `as` saturates, so an index past any array just misses
    shared_array_ref(items)
        .get(index as usize)
        .map_or(f64::NAN, |element| {
            thaw_json_own_number(&**element, key, length)
        })
}

/// `value[key].length` when `value` is a plain object whose field is a stored string or array, else NaN.
#[no_mangle]
pub extern "C" fn thaw_json_field_length(
    value: *const Value,
    key: *const c_char,
    length: usize,
) -> f64 {
    let Some(value @ Value::Object(_)) = (unsafe { value.as_ref() }) else {
        return f64::NAN;
    };
    // SAFETY: compiled code passes a native key, with its byte length when it is a literal.
    let bytes = unsafe { key_bytes(key, length) };
    if matches!(bytes, b"length" | b"size")
        || is_branded_wrapper(value)
        || error_ref(value).is_some()
    {
        return f64::NAN;
    }
    let canonical;
    let key = if bytes.is_ascii() {
        bytes
    } else {
        canonical = canonical_key(bytes);
        &canonical
    };
    match value
        .as_object()
        .and_then(|fields| fields.get(key).map(|v| &**v))
    {
        // a leading control byte marks a symbol or another wire value, not a string
        Some(Value::String(text)) if text.as_bytes().first().is_none_or(|byte| *byte >= b' ') => {
            text_length(text) as f64
        }
        Some(Value::Array(items)) => shared_array_ref(items).len() as f64,
        _ => f64::NAN,
    }
}

/// The value when it is a stored number, else NaN (a stored number is never NaN).
///
/// # Safety
/// `value` is null or a live JSON value.
#[no_mangle]
pub unsafe extern "C" fn thaw_json_peek_number(value: *const Value) -> f64 {
    match unsafe { value.as_ref() } {
        Some(value @ Value::Number(_)) => json_to_number(value),
        _ => f64::NAN,
    }
}

#[no_mangle]
pub extern "C" fn thaw_json_as_number(value: *mut Value) -> f64 {
    let value = unsafe { &*value };
    json_to_number(value)
}

/// The canonical decimal text of a Json-backed BigInt, or `None` after
/// recording a host error.
fn json_bigint_decimal(value: *const Value) -> Option<String> {
    let Some(value) = (unsafe { value.as_ref() }) else {
        set_host_error("Missing Json BigInt value".into());
        return None;
    };
    let decimal = match value {
        Value::BigInt(decimal) => decimal.clone(),
        Value::Host(lease) => {
            match host_query(lease, 0).as_deref() {
                Some("bigint") => {}
                Some(_) => {
                    set_host_error("Json value is not a BigInt".into());
                    return None;
                }
                None => return None,
            }
            // `host_query` recorded the callback error on failure. Return
            // immediately so the LLVM caller consumes it before any further host call.
            host_query(lease, 10)?
        }
        _ => {
            set_host_error("Json value is not a BigInt".into());
            return None;
        }
    };
    if !canonical_bigint_decimal(&decimal) {
        set_host_error("Invalid Json BigInt decimal".into());
        return None;
    }
    Some(decimal)
}

/// Read a Json-backed BigInt into a raw signed i64 (values outside that range
/// fail through the host-error channel). Compiled code uses
/// `thaw_json_as_bigint_decimal` instead and parses arbitrary precision.
///
/// # Safety
/// `value` must point to a live Json value allocated by this runtime.
#[no_mangle]
pub unsafe extern "C" fn thaw_json_as_bigint_i64(value: *const Value) -> i64 {
    let Some(decimal) = json_bigint_decimal(value) else {
        return 0;
    };
    match decimal.parse::<i64>() {
        Ok(value) => value,
        Err(_) => {
            set_host_error("Json BigInt is outside native i64 range".into());
            0
        }
    }
}

/// The exact decimal digits of a Json-backed BigInt (null after a host error).
///
/// # Safety
/// `value` must point to a live Json value allocated by this runtime.
#[no_mangle]
pub unsafe extern "C" fn thaw_json_as_bigint_decimal(value: *const Value) -> *const c_char {
    json_bigint_decimal(value).map_or(std::ptr::null(), |decimal| {
        thaw_arena::owned_string(decimal).cast_const()
    })
}

/// Real ECMAScript `ToNumber`, for every `Value` shape this file can
/// actually produce. A missing-key/index sentinel (`is_napi_undefined`)
/// reads as `NaN`, matching real `Number(undefined)` -- so a missing key
/// is neither `== 0` nor usable in arithmetic, exactly like real JS.
fn json_to_number(value: &Value) -> f64 {
    // the common case, ahead of the tests for the wrapper objects
    if let Value::Number(number) = value {
        return number.as_f64().unwrap_or(0.0);
    }
    if let Some(number) = non_finite_number(value) {
        return number;
    }
    if is_napi_undefined(value) {
        return f64::NAN;
    }
    match value {
        Value::Number(number) => number.as_f64().unwrap_or(0.0),
        Value::BigInt(decimal) => decimal.parse::<f64>().unwrap_or(f64::NAN),
        Value::Null => 0.0,
        Value::Bool(flag) => f64::from(*flag),
        Value::String(text) => javascript_string_to_number(text),
        Value::Wtf8(bytes) => javascript_string_to_number(&wtf8_to_string(bytes)),
        Value::Array(_) => {
            let joined = unsafe { thaw_json_array_join(value, c",".as_ptr()) };
            let number = javascript_string_to_number(&to_str(joined));
            unsafe { thaw_cstring_destroy(joined.cast_mut()) };
            number
        }
        Value::Object(_) if thaw_json_is_date_shape(value) != 0 => thaw_json_date_timestamp(value),
        Value::Object(_) | Value::Bytes(_) => f64::NAN,
        Value::Host(lease) => host_query(lease, 16)
            .map(|text| javascript_string_to_number(&text))
            .unwrap_or(f64::NAN),
    }
}

unsafe extern "C" {
    fn thaw_string_to_number(value: *const c_char) -> f64;
    fn thaw_number_to_string(value: f64) -> *const c_char;
    /// Defined in thaw-runtime's `native_values/date.rs` -- resolved at
    /// link time the same way `thaw_string_to_number` above already is
    /// (thaw-std has no direct crate dependency on thaw-runtime; both
    /// land in the same final linked binary).
    fn thaw_date_to_iso_string(timestamp: f64) -> *const c_char;
    /// Defined in thaw-runtime's `native_values/strings.rs`: the `Symbol.for` registry (same link-time resolution).
    fn thaw_symbol_for(description: *const c_char) -> *const c_char;
    /// Defined in thaw-runtime's `native_values/errors.rs` (same link-time resolution).
    fn thaw_error_name(message: *const c_char) -> *const c_char;
    fn thaw_error_message(message: *const c_char) -> *const c_char;
    /// The error text with its side-table props baked in as a `\u{5}` bag (the text itself when none).
    fn thaw_error_with_props(message: *const c_char) -> *const c_char;
    /// `thaw_error_with_props` plus the Error's identity pointer, for a text copy that becomes a
    /// Json string value (see `error_ref`).
    fn thaw_error_json_text(message: *const c_char) -> *const c_char;
    fn thaw_error_get_prop_json(error: *const c_char, key: *const c_char) -> *const c_char;
    fn thaw_error_set_prop(error: *const c_char, key: *const c_char, json: *const c_char) -> bool;
    fn thaw_error_has_prop(error: *const c_char, key: *const c_char) -> bool;
    fn thaw_error_delete_prop(error: *const c_char, key: *const c_char) -> bool;
    fn thaw_error_entries_json(error: *const c_char) -> *const c_char;
    fn thaw_error_is_instance(message: *const c_char, class_name: *const c_char) -> bool;
    fn thaw_error_stack_frames(frame: usize, ra: usize, cut: *const c_char) -> *const c_char;
    fn thaw_error_frames(error: *const c_char) -> *const c_char;
    fn thaw_error_cause(message: *const c_char) -> *const c_char;
    fn thaw_error_code(message: *const c_char) -> *const c_char;
    fn thaw_error_to_string(message: *const c_char) -> *const c_char;
}

/// A `console.log`/`JSON.stringify`-ready rendering of a `Date`-shaped
/// `Json` value (`thaw_json_is_date_shape`'s exact `{"timestamp": N}`
/// convention, `platform_globals/dates.js`'s own wire format) as real
/// JS's `Date.prototype.toISOString()` text. `None` when `value` isn't
/// Date-shaped at all -- the caller falls through to its own generic
/// handling. `Some(None)` when it *is* Date-shaped but the timestamp is
/// non-finite/out-of-range (an invalid Date, `new Date(NaN)`) -- distinct
/// from `None` because real `Date.prototype.toJSON` still special-cases
/// this (returns `null` rather than throwing, and `String(date)`/
/// `console.log` gives `"Invalid Date"`), so a caller needs to tell
/// "not a Date" apart from "a Date, but an invalid one" rather than
/// silently falling through to generic object serialization for the
/// latter (which previously leaked the raw `{"timestamp":null}` wire
/// shape instead of either of those).
fn date_iso_string(value: &Value) -> Option<Option<String>> {
    if thaw_json_is_date_shape(value as *const Value) == 0 {
        return None;
    }
    let timestamp = thaw_json_date_timestamp(value as *const Value);
    let text = unsafe { thaw_date_to_iso_string(timestamp) };
    Some(if text.is_null() {
        None
    } else {
        Some(to_str(text))
    })
}

fn javascript_string_to_number(text: &str) -> f64 {
    let Ok(text) = CString::new(text) else {
        return f64::NAN;
    };
    unsafe { thaw_string_to_number(text.as_ptr()) }
}

/// `Array.prototype.join` on a dynamic (`Json`) array value -- e.g. a
/// `Json`-typed value returned by a dynamic call
/// (`Array.prototype.map.call(...).join(", ")`, real test262 harness). Joins
/// each element's JavaScript `String()` form with `separator`, treating
/// `null`/`undefined` as an empty string (unlike `thaw_json_as_string`, which
/// renders them "null"/"undefined" for a bare `String(value)`).
///
/// # Safety
/// `value` must be null or point to a valid JSON `Value`; `separator` must
/// point to a valid NUL-terminated string.
#[no_mangle]
pub unsafe extern "C" fn thaw_json_array_join(
    value: *const Value,
    separator: *const c_char,
) -> *const c_char {
    let separator = to_str(separator);
    // A host-owned array (a live view of a native array, or a JS array) is read
    // element by element through the host.
    let host_items: Vec<Slot>;
    let items: &[Slot] = match unsafe { value.as_ref() } {
        Some(Value::Array(items)) => shared_array_ref(items),
        Some(Value::Host(lease)) if host_query(lease, 4).as_deref() == Some("1") => {
            let length = match host_get_property(lease, b"length") {
                Value::Number(number) => number.as_u64().unwrap_or(0) as usize,
                _ => 0,
            };
            host_items = (0..length)
                .map(|index| host_get_property(lease, index.to_string().as_bytes()))
                .collect();
            &host_items
        }
        _ => return CString::new("").unwrap_or_default().into_raw(),
    };
    // A cyclic array contributes "" where it meets itself again, as in `Array.prototype.join`.
    let key = items.as_ptr() as usize;
    if JOINING.with(|joining| joining.borrow().contains(&key)) {
        return CString::new("").unwrap_or_default().into_raw();
    }
    JOINING.with(|joining| joining.borrow_mut().push(key));
    let mut joined = String::new();
    for (index, item) in items.iter().enumerate() {
        if index > 0 {
            joined.push_str(&separator);
        }
        match &**item {
            Value::Null => {}
            other if is_napi_undefined(other) => {}
            other => {
                let text = thaw_json_as_string(other as *const Value as *mut Value);
                joined.push_str(&to_str(text));
                thaw_cstring_destroy(text as *mut c_char);
            }
        }
    }
    JOINING.with(|joining| joining.borrow_mut().pop());
    thaw_arena::owned_string(joined)
}

thread_local! {
    /// Arrays currently being joined (cycle guard for `thaw_json_array_join`).
    static JOINING: RefCell<Vec<usize>> = const { RefCell::new(Vec::new()) };
}

/// The string-valued `key` of a caught (live) Json value, if it has one.
fn caught_json_text(value: *mut Value, key: &str) -> Option<String> {
    let key = std::ffi::CString::new(key).ok()?;
    let found = thaw_json_get(value, key.as_ptr());
    match unsafe { &*found } {
        Value::String(text) => Some(text.clone().into_string()),
        _ => None,
    }
}

/// `String(error)` / `error.toString()` for a caught value that arrived as live Json:
/// `Name: message` for an Error-like object (a `name` or `message` string), `[object Object]`
/// otherwise. Mirrors `thaw_error_to_string` for the framed-string carrier member.
#[no_mangle]
pub extern "C" fn thaw_json_error_to_string(value: *mut Value) -> *const c_char {
    let text = match unsafe { &*value } {
        Value::String(text) => text.clone(),
        Value::Object(_) | Value::Host(_) => {
            let name = caught_json_text(value, "name");
            let message = caught_json_text(value, "message");
            (if name.is_none() && message.is_none() {
                "[object Object]".to_string()
            } else {
                // ponytail: a live-Json error never gets Node's `[CODE]` (the hidden runtime-error flag is not readable here)
                let name = name.unwrap_or_else(|| "Error".to_string());
                let message = message.unwrap_or_default();
                if message.is_empty() {
                    name
                } else if name.is_empty() {
                    message
                } else {
                    format!("{name}: {message}")
                }
            })
            .into()
        }
        _ => return thaw_json_as_string(value),
    };
    thaw_arena::owned_string(text.as_bytes())
}

/// `error.stack` for a caught live Json value: its own `stack` string if it has one, else the
/// first line a real stack always starts with (`Name: message`; a native binary has no frames
/// to append), else `undefined`.
#[no_mangle]
pub extern "C" fn thaw_json_error_stack(value: *mut Value) -> *mut Value {
    // `delete error.stack` removed the own property: nothing derives a header afterwards.
    if let Some(error) = unsafe { value.as_ref() }.and_then(error_ref) {
        if !error_has_prop(error, b"stack") {
            return leak(napi_undefined_value());
        }
    }
    // `e.stack = x; delete e.stack` on a promoted caught Error leaves no own `stack`.
    if let Some(Value::Object(shared)) = unsafe { value.as_ref() } {
        if !shared_object_ref(shared).contains_key(b"stack".as_slice()) && stack_was_deleted(shared)
        {
            return leak(napi_undefined_value());
        }
    }
    if let Some(stack) = caught_json_text(value, "stack").filter(|stack| !stack.is_empty()) {
        return leak(Value::String(stack.into()));
    }
    // A live JS Error whose own `stack` is gone (`delete e.stack`) reads `undefined`.
    if let Some(Value::Host(lease)) = unsafe { value.as_ref() } {
        if host_query(lease, 22).as_deref() == Some("1") {
            let stack = thaw_json_get(value, c"stack".as_ptr());
            if is_napi_undefined(unsafe { &*stack }) {
                return leak(napi_undefined_value());
            }
        }
    }
    if caught_json_text(value, "name").is_none() && caught_json_text(value, "message").is_none() {
        return leak(napi_undefined_value());
    }
    let text = thaw_json_error_to_string(value);
    leak(Value::String(
        (unsafe { CStr::from_ptr(text) }
            .to_string_lossy()
            .into_owned())
        .into(),
    ))
}

/// `thaw_json_as_string` for a value landing in a `string`/`Error`-typed native slot (a callback
/// parameter, annotated `: Error` -- which lowers to `Str`): a live JS Error becomes the native
/// framed Error text (name, message, own properties), not `String(error)`.
#[no_mangle]
pub extern "C" fn thaw_json_as_string_value(value: *mut Value) -> *const c_char {
    if let Some(Value::Host(lease)) = unsafe { value.as_ref() } {
        if host_query(lease, 22).as_deref() == Some("1") {
            let name = caught_json_text(value, "name").unwrap_or_else(|| "Error".into());
            let message = caught_json_text(value, "message").unwrap_or_default();
            if let Some(mut framed) =
                thaw_arena::error_wire::encode_tagged(name.as_bytes(), message.as_bytes(), None)
                    .and_then(|bytes| String::from_utf8(bytes).ok())
            {
                // Own properties (`code`, ...) ride after the frame, as for a caught exception.
                let properties =
                    host_query(lease, 28).filter(|text| text != "{}" && !text.is_empty());
                // The id only has a consumer where the thaw-js Error factory is registered.
                let owner = ERROR_FACTORY_OPERATIONS
                    .with(|slot| slot.get().is_some())
                    .then(|| host_query(lease, 21))
                    .flatten()
                    .and_then(|hex| usize::from_str_radix(&hex, 16).ok())
                    .filter(|&pointer| pointer != 0);
                if owner.is_some() {
                    thaw_arena::note_error_id();
                }
                let bag = match (properties, owner) {
                    (properties, None) => properties,
                    (None, Some(owner)) => Some(format!("{{\"\\u0000id\":{owner}}}")),
                    (Some(properties), Some(owner)) => match properties.strip_suffix('}') {
                        Some(open) => Some(format!("{open},\"\\u0000id\":{owner}}}")),
                        None => Some(properties),
                    },
                };
                if let Some(bag) = bag {
                    framed.push('\u{5}');
                    framed.push_str(&bag);
                }
                let copy = thaw_arena::owned_string(framed);
                if let Some(owner) = owner {
                    thaw_arena::register_native_error_alias(copy, owner);
                }
                return copy;
            }
        }
    }
    thaw_json_as_string(value)
}

thread_local! {
    /// Native strings that were copied out of a JS/Json *string* and merely look like a framed Error
    /// (`\u{1}Name\u{1}...`): they must reach JS as that string, not be rebuilt as an Error.
    static PLAIN_FRAMED_STRINGS: std::cell::RefCell<std::collections::HashSet<usize>> =
        std::cell::RefCell::new(std::collections::HashSet::new());
}

fn reset_plain_framed_strings(_: bool) {
    PLAIN_FRAMED_STRINGS.with(|set| set.borrow_mut().clear());
}

/// Records `copy` (a string copied from a non-Error value) when its text looks like a framed Error.
fn note_plain_framed_string(copy: *const c_char) {
    if !copy.is_null() && unsafe { *copy } == 1 {
        thaw_arena::register_reset_hook(reset_plain_framed_strings);
        PLAIN_FRAMED_STRINGS.with(|set| set.borrow_mut().insert(copy as usize));
    }
}

#[no_mangle]
pub extern "C" fn thaw_json_as_string(value: *mut Value) -> *const c_char {
    let value = unsafe { &*value };
    let text = match value {
        Value::Bool(flag) => {
            if *flag {
                "true".to_string()
            } else {
                "false".to_string()
            }
        }
        Value::Number(_) => {
            let formatted = unsafe { thaw_number_to_string(json_to_number(value)) };
            if formatted.is_null() {
                return std::ptr::null();
            }
            let bytes = unsafe { CStr::from_ptr(formatted) }.to_bytes();
            return thaw_arena::owned_string(bytes);
        }
        Value::String(s) => {
            let copy = thaw_arena::owned_string(s.as_bytes());
            // The copy of an Error is that Error again (props, `===`).
            if let Some(id) = error_id(s.as_bytes()) {
                thaw_arena::register_native_error_alias(copy, id);
            } else {
                note_plain_framed_string(copy);
            }
            return copy;
        }
        Value::BigInt(decimal) => decimal.clone(),
        // A lone-surrogate string keeps its raw WTF-8 bytes (a `String`
        // couldn't hold them).
        Value::Wtf8(bytes) => return thaw_arena::owned_string(bytes),
        Value::Null => "null".to_string(),
        // Matches real JS `String(undefined)` -- without this, `other`
        // below would stringify the sentinel's own raw JSON shape
        // (`{"$__thaw_napi_undefined$":true}`) instead. Also fixes
        // `thaw_jit_dictionary_get`'s string-kind path, which calls this
        // function.
        other if is_napi_undefined(other) => "undefined".to_string(),
        // Matches real JS `String(NaN)`/`String(Infinity)` -- without
        // this, `other` below would stringify the `$__thaw_non_finite$`
        // sentinel's own raw JSON shape instead.
        other if non_finite_number(other).is_some() => {
            non_finite_display(non_finite_number(other).unwrap()).to_string()
        }
        Value::Array(_) => {
            return unsafe { thaw_json_array_join(value, c",".as_ptr()) };
        }
        other @ Value::Object(_) if is_native_iterator(other) => "[object Generator]".to_string(),
        Value::Bytes(bytes) => match bytes.kind() {
            0 => String::from_utf8_lossy(bytes.bytes()).into_owned(),
            1 if bytes.is_shared() => "[object SharedArrayBuffer]".to_string(),
            1 => "[object ArrayBuffer]".to_string(),
            2 => "[object DataView]".to_string(),
            _ => bytes
                .bytes()
                .iter()
                .map(u8::to_string)
                .collect::<Vec<_>>()
                .join(","),
        },
        // A branded Buffer wrapper stringifies as its utf8 text, as `Buffer#toString()` does.
        Value::Object(_) => match branded_buffer_bytes(value) {
            Some(bytes) => String::from_utf8_lossy(&bytes).into_owned(),
            None => "[object Object]".to_string(),
        },
        Value::Host(lease) => {
            // A registered/well-known thaw-js Symbol is its native wire text (what `any` holds for a Symbol).
            if let Some(wire) = host_symbol_wire(lease) {
                return thaw_arena::owned_string(&wire);
            }
            let encoded = host_query(lease, 3).unwrap_or_else(|| "\"\"".into());
            (match JsonParser::new(encoded.as_bytes()).parse() {
                Some(Value::String(text)) if text.starts_with('\u{1}') => {
                    let copy = thaw_arena::owned_string(text.as_str());
                    note_plain_framed_string(copy);
                    return copy;
                }
                Some(Value::String(text)) => text,
                Some(Value::Wtf8(bytes)) => return thaw_arena::owned_string(bytes),
                _ => String::new().into(),
            })
            .into_string()
        }
    };
    thaw_arena::owned_string(text)
}

#[no_mangle]
/// # Safety
/// `value` must point to a live JSON value allocated by this runtime.
pub unsafe extern "C" fn thaw_json_typeof(value: *const Value) -> *const c_char {
    let value = unsafe { &*value };
    if is_napi_undefined(value) {
        return c"undefined".as_ptr();
    }
    if non_finite_number(value).is_some() {
        return c"number".as_ptr();
    }
    match value {
        Value::Null | Value::Array(_) | Value::Object(_) | Value::Bytes(_) => c"object".as_ptr(),
        // A Json copy of an Error is an object.
        Value::String(_) if error_ref(value).is_some() => c"object".as_ptr(),
        Value::Host(lease) => match host_query(lease, 0).as_deref() {
            Some("undefined") => c"undefined".as_ptr(),
            Some("boolean") => c"boolean".as_ptr(),
            Some("number") => c"number".as_ptr(),
            Some("string") => c"string".as_ptr(),
            Some("function") => c"function".as_ptr(),
            Some("symbol") => c"symbol".as_ptr(),
            Some("bigint") => c"bigint".as_ptr(),
            _ => c"object".as_ptr(),
        },
        Value::Bool(_) => c"boolean".as_ptr(),
        Value::Number(_) => c"number".as_ptr(),
        Value::BigInt(_) => c"bigint".as_ptr(),
        // A Symbol held in `any` is its wire text.
        Value::String(text) if is_symbol_key_wire(text.as_bytes()) => c"symbol".as_ptr(),
        Value::String(_) | Value::Wtf8(_) => c"string".as_ptr(),
    }
}

/// `Object.prototype.toString.call(value)` for a `Json` (`any`) value. Static types cannot tell
/// a Map from a plain object once it is `any`, so the tag comes from the value's brand: a Map,
/// Set, RegExp or Buffer wrapper crossed into `any` (`__thaw_json_brand_wrapper`). A live host
/// handle asks the engine (host query 32: its own `Object.prototype.toString`).
#[no_mangle]
pub unsafe extern "C" fn thaw_json_object_tag(value: *const Value) -> *const c_char {
    let value = unsafe { &*value };
    thaw_arena::owned_string(json_object_tag(value))
}

fn json_object_tag(value: &Value) -> String {
    if is_napi_undefined(value) {
        return "[object Undefined]".into();
    }
    if non_finite_number(value).is_some() {
        return "[object Number]".into();
    }
    let name = match value {
        Value::Null => "Null",
        Value::Bool(_) => "Boolean",
        Value::Number(_) => "Number",
        Value::BigInt(_) => "BigInt",
        Value::String(_) if error_ref(value).is_some() => "Error",
        Value::String(_) | Value::Wtf8(_) => "String",
        Value::Array(_) => "Array",
        Value::Object(_) => {
            if branded_buffer_bytes_shape(value) {
                "Uint8Array"
            } else if thaw_json_is_date_shape(value as *const Value) == 1 {
                "Date"
            } else {
                branded_collection_tag(value).unwrap_or("Object")
            }
        }
        Value::Host(lease) => {
            return host_query(lease, 32).unwrap_or_else(|| "[object Object]".into());
        }
        Value::Bytes(bytes) if bytes.typed != 0 => bytes.typed_name(),
        Value::Bytes(bytes) => match bytes.kind() {
            1 if bytes.is_shared() => "SharedArrayBuffer",
            1 => "ArrayBuffer",
            2 => "DataView",
            _ => "Uint8Array",
        },
    };
    format!("[object {name}]")
}

/// `Map`/`Set`/`RegExp` for a branded one-field wrapper with that sentinel key, else `None`.
fn branded_collection_tag(value: &Value) -> Option<&'static str> {
    if !is_branded_wrapper(value) {
        return None;
    }
    let fields = value.as_object()?;
    if fields.len() != 1 {
        return None;
    }
    [
        (b"__thaw_map_entries__".as_slice(), "Map"),
        (b"__thaw_set_values__".as_slice(), "Set"),
        (b"__thaw_regexp__".as_slice(), "RegExp"),
    ]
    .into_iter()
    .find(|(key, _)| fields.contains_key(key))
    .map(|(_, tag)| tag)
}

/// A branded `{"type":"Buffer","data":[..]}` wrapper (see `branded_buffer_bytes`).
fn branded_buffer_bytes_shape(value: &Value) -> bool {
    is_branded_wrapper(value) && buffer_shape_legacy(value as *const Value) == 1
}

/// Returns `0` or `1` rather than a Rust `bool` -- deliberately avoids
/// relying on `bool`'s C ABI representation across the FFI boundary; the
/// LLVM caller compares this against zero itself (see `compile_expr`'s
/// `JsonAsBool` case in hir_codegen.rs).
#[no_mangle]
pub extern "C" fn thaw_json_as_bool(value: *mut Value) -> u8 {
    let value = unsafe { &*value };
    if is_napi_undefined(value) {
        return 0;
    }
    if let Some(number) = non_finite_number(value) {
        return u8::from(!number.is_nan());
    }
    match value {
        Value::Null => 0,
        Value::Bool(value) => u8::from(*value),
        Value::Number(value) => u8::from(value.as_f64().is_some_and(|value| value != 0.0)),
        Value::BigInt(value) => u8::from(value != "0"),
        Value::String(value) => u8::from(!value.is_empty()),
        Value::Wtf8(bytes) => u8::from(!bytes.is_empty()),
        Value::Array(_) | Value::Object(_) | Value::Bytes(_) => 1,
        Value::Host(lease) => u8::from(host_query(lease, 1).as_deref() == Some("1")),
    }
}

/// `JSON.stringify` drops `undefined` and function values (`null` inside arrays).
fn is_json_undefined(value: &Value) -> bool {
    is_napi_undefined(value)
        || matches!(value, Value::Host(lease) if host_query(lease, 0).as_deref() == Some("function"))
}

// The graph-plain lookup is a hash probe: these ask it only once the shape matches.
fn is_napi_undefined(value: &Value) -> bool {
    matches!(
        value,
        Value::Object(object)
            if shared_object_ref(object).len() == 1 && matches!(
                shared_object_ref(object).get(b"$__thaw_napi_undefined$".as_slice()).map(|v| &**v),
                Some(Value::Bool(true))
            )
    ) && !is_graph_plain_object(value)
}

/// True for the write-only sentinel wrapper `coerce_to_declared`'s
/// `Json`-target branch produces for a `RegExp`/`Map`/`Set` value
/// crossing into `any` (`inference/coercions.rs`): `{"__thaw_regexp__":
/// {...}}` / `{"__thaw_map_entries__": [...]}` / `{"__thaw_set_values__":
/// [...]}`, always the object's one and only field. Real JS gives `{}`
/// for `JSON.stringify(/re/)` / `JSON.stringify(new Map())` /
/// `JSON.stringify(new Set())` (none of the three have their own
/// enumerable properties), so the wrapper should stringify the same way
/// instead of leaking its internal representation.
fn is_thaw_internal_wrapper(value: &Value) -> bool {
    let Some(fields) = value.as_object().filter(|_| is_branded_wrapper(value)) else {
        return false;
    };
    fields.len() == 1
        && fields.keys().next().is_some_and(|key| {
            [
                b"__thaw_regexp__".as_slice(),
                b"__thaw_map_entries__",
                b"__thaw_set_values__",
            ]
            .contains(&key.as_slice())
        })
}

/// General form of `is_thaw_internal_wrapper`'s own key check -- true
/// when `value` is an object whose one and only field is named `key`.
/// Backs `RegExp`/`Map`/`Set`'s own `instanceof` check against a
/// `Json`-typed (`any`) value (`lower_bin_expr`'s `InstanceOf` case,
/// `thaw-hir`'s `expressions/lowering.rs`): a value tagged with e.g.
/// `__thaw_regexp__` when it crossed into `any` is recognized as one
/// again the same way `regexp_wrapper_property`/`is_thaw_internal_
/// wrapper` already do for property reads and `JSON.stringify`, just
/// generalized to take the key as a runtime argument instead of a
/// fixed set.
/// `Error.captureStackTrace(target)` on a plain object: an own `stack` of `name: message` (V8's
/// `Error.prototype.toString` defaults) plus the generated frame line.
#[cfg(all(any(target_os = "linux", target_os = "macos"), target_arch = "x86_64"))]
#[unsafe(naked)]
#[no_mangle]
pub unsafe extern "C" fn thaw_json_capture_stack_trace(
    value: *mut Value,
    cut: *const c_char,
) -> f64 {
    // Hands the compiled caller's frame pointer and return address to the implementation.
    core::arch::naked_asm!(
        "mov rdx, rbp",
        "mov rcx, [rsp]",
        "jmp {inner}",
        inner = sym thaw_json_capture_stack_trace_at,
    )
}

/// See the x86-64 variant.
#[cfg(all(any(target_os = "linux", target_os = "macos"), target_arch = "aarch64"))]
#[unsafe(naked)]
#[no_mangle]
pub unsafe extern "C" fn thaw_json_capture_stack_trace(
    value: *mut Value,
    cut: *const c_char,
) -> f64 {
    core::arch::naked_asm!(
        "mov x2, x29",
        "mov x3, x30",
        "b {inner}",
        inner = sym thaw_json_capture_stack_trace_at,
    )
}

/// See the x86-64 variant; without a known frame layout no frames are captured.
#[cfg(not(all(
    any(target_os = "linux", target_os = "macos"),
    any(target_arch = "x86_64", target_arch = "aarch64")
)))]
#[no_mangle]
pub unsafe extern "C" fn thaw_json_capture_stack_trace(
    value: *mut Value,
    cut: *const c_char,
) -> f64 {
    unsafe { thaw_json_capture_stack_trace_at(value, cut, 0, 0) }
}

unsafe extern "C" fn thaw_json_capture_stack_trace_at(
    value: *mut Value,
    cut: *const c_char,
    frame: usize,
    ra: usize,
) -> f64 {
    if value.is_null() || error_ref(unsafe { &*value }).is_some() {
        return 0.0;
    }
    let text = |key: *const c_char, default: &str| match unsafe { &*thaw_json_get(value, key) } {
        Value::String(text) => text.clone(),
        _ => default.to_string().into(),
    };
    let (name, message) = (
        text(c"name".as_ptr(), "Error"),
        text(c"message".as_ptr(), ""),
    );
    let header = match (name.is_empty(), message.is_empty()) {
        (true, _) => message.into_string(),
        (_, true) => name.into_string(),
        _ => format!("{name}: {message}"),
    };
    let frames = unsafe { thaw_error_stack_frames(frame, ra, cut) };
    let frames = if frames.is_null() {
        String::new()
    } else {
        to_str(frames)
    };
    object_insert(
        value,
        c"stack".as_ptr(),
        Value::String((header + &frames).into()),
    );
    // V8 defines `stack` non-enumerable.
    match unsafe { value.as_ref() } {
        Some(Value::Object(shared)) => hide_key(shared, b"stack"),
        Some(Value::Host(lease)) => {
            host_property_predicate(lease, b"stack", 4);
        }
        _ => {}
    }
    0.0
}

/// `value instanceof <ErrorClass>` for a Json copy of an Error (0 for every other value).
#[no_mangle]
pub extern "C" fn thaw_json_is_error_instance(value: *const Value, class: *const c_char) -> u8 {
    if let Some(Value::Host(lease)) = unsafe { value.as_ref() } {
        if let Some(frame) = lease.error_frame.get() {
            return u8::from(unsafe { thaw_error_is_instance(frame.as_ptr(), class) });
        }
        // A lease standing for a native Error answers from that Error's ancestry (user subclasses).
        if let Some(error) = native_error_for_lease(lease) {
            return u8::from(unsafe { thaw_error_is_instance(error, class) });
        }
        return u8::from(host_error_instance(lease, class));
    }
    let Some(error) = unsafe { value.as_ref() }.and_then(error_ref) else {
        return 0;
    };
    u8::from(unsafe { thaw_error_is_instance(error, class) })
}

/// `instanceof` for a live thaw-js Error lease, gated on the Error factory (a program with no JS engine has
/// no such lease). The host only reports the Error family (query 22), so the class is the Error
/// itself or the lease's own `name` (a native subclass's name); deeper user subclasses are not
/// matched.
// ponytail: name-equality class check, not a prototype-chain walk; upgrade if a user subclass with an inherited name needs it.
fn host_error_instance(lease: &HostLease, class: *const c_char) -> bool {
    if ERROR_FACTORY_OPERATIONS.with(|slot| slot.get().is_none())
        || host_query(lease, 22).as_deref() != Some("1")
    {
        return false;
    }
    let class = to_str(class);
    if class == "Error" {
        return true;
    }
    matches!(host_get_property(lease, b"name"), Value::String(name) if name.as_str() == class)
}

/// Records on the live projection of a caught Error which Error it stands for, so `instanceof`
/// answers from that Error's class chain.
#[no_mangle]
pub extern "C" fn thaw_json_mark_error_projection(value: *const Value, frame: *const c_char) -> u8 {
    let Some(Value::Host(lease)) = (unsafe { value.as_ref() }) else {
        return 0;
    };
    u8::from(
        lease
            .error_frame
            .set(unsafe { std::ffi::CStr::from_ptr(frame) }.to_owned())
            .is_ok(),
    )
}

#[no_mangle]
pub extern "C" fn thaw_json_has_wrapper_key(value: *const Value, key: *const c_char) -> u8 {
    let Some(value) = (unsafe { value.as_ref() }) else {
        return 0;
    };
    // A live Host lease is the handle marker's native form.
    if let Value::Host(lease) = value {
        let key = to_key(key);
        // `instanceof Map` / `instanceof Set` of a host collection (a JS Map or a native view).
        let collection = match key.as_slice() {
            b"__thaw_map_entries__" => "map",
            b"__thaw_set_values__" => "set",
            b"__thaw_regexp__" => "regexp",
            _ => return u8::from(key.as_slice() == b"__thaw_js_handle_id__"),
        };
        return u8::from(host_query(lease, 24).as_deref() == Some(collection));
    }
    let Some(fields) = value.as_object().filter(|_| is_branded_wrapper(value)) else {
        return 0;
    };
    let key = to_key(key);
    u8::from(fields.len() == 1 && fields.keys().next().is_some_and(|field| *field == key))
}

/// `NaN`/`Infinity`/`-Infinity` have no JSON representation at all --
/// real `JSON.stringify` collapses them to `null`, and even if it
/// didn't, `serde_json::Number` structurally cannot hold a non-finite
/// value (`Number::from_f64` returns `None` for one). `platform_globals/
/// dates.js`'s `__thaw_json_safe_stringify` replacer tags one of these
/// as `{"$__thaw_non_finite$": "NaN" | "Infinity" | "-Infinity"}`
/// instead of letting it collapse silently -- this recognizes that
/// shape and recovers the real `f64` it stands for, mirroring
/// `is_napi_undefined`'s exact pattern for the sibling `undefined`
/// sentinel.
fn non_finite_number(value: &Value) -> Option<f64> {
    let Value::Object(object) = value else {
        return None;
    };
    let fields = shared_object_ref(object);
    if fields.len() != 1 {
        return None;
    }
    let number = match fields.get(b"$__thaw_non_finite$".as_slice())?.as_str()? {
        "NaN" => f64::NAN,
        "Infinity" => f64::INFINITY,
        "-Infinity" => f64::NEG_INFINITY,
        _ => return None,
    };
    (!is_graph_plain_object(value)).then_some(number)
}

/// Whether `value` is a native byte view or a `{"type":"Buffer","data":[...]}` object (Node's `Buffer.toJSON` shape).
/// Internal wire code uses this; compiled code asks `thaw_json_is_buffer_shape`, which only a real byte view answers.
fn buffer_shape_legacy(value: *const Value) -> u8 {
    let Some(value) = (unsafe { value.as_ref() }) else {
        return 0;
    };
    if matches!(value, Value::Bytes(_)) {
        return 1;
    }
    let Value::Object(fields) = value else {
        return 0;
    };
    let fields = shared_object_ref(fields);
    u8::from(
        fields.get(b"type".as_slice()).and_then(|v| v.as_str()) == Some("Buffer")
            && fields.get(b"data".as_slice()).is_some_and(|v| v.is_array())
            && !is_graph_plain_object(value),
    )
}

/// Whether `value` is a native `Buffer` / `Uint8Array` (`instanceof Uint8Array`, Buffer-method dispatch on `any`).
/// Only a real byte view qualifies: a parsed `{"type":"Buffer","data":[...]}` object is plain data, as in Node
/// (`Buffer.from(obj)` still accepts it). An `ArrayBuffer` / `DataView` is not a Uint8Array.
#[no_mangle]
pub extern "C" fn thaw_json_is_buffer_shape(value: *const Value) -> u8 {
    u8::from(
        matches!(unsafe { value.as_ref() }, Some(Value::Bytes(bytes)) if matches!(bytes.kind(), 0 | 3)),
    )
}

/// A live JS object that is not an array (a candidate for the iteration
/// protocol). Plain native Json arrays and scalars answer `0`, so `for...of`
/// keeps its direct array loop for them.
#[no_mangle]
pub extern "C" fn thaw_json_is_live_iterable(value: *const Value) -> u8 {
    let Some(Value::Host(lease)) = (unsafe { value.as_ref() }) else {
        return 0;
    };
    u8::from(
        host_query(lease, 9).as_deref() == Some("1")
            && host_query(lease, 4).as_deref() == Some("0"),
    )
}

/// A reified `any` generator: the object carries the `__thawNativeIterator`
/// marker (see `generator_protocol_object`).
#[no_mangle]
pub extern "C" fn thaw_json_is_native_iterator(value: *const Value) -> u8 {
    u8::from(unsafe { value.as_ref() }.is_some_and(is_native_iterator))
}

fn is_native_iterator(value: &Value) -> bool {
    match value {
        Value::Object(object) => {
            shared_object_ref(object).contains_key(b"__thawNativeIterator".as_slice())
        }
        // Stored in an array or field the protocol object is a host-backed alias.
        Value::Host(lease) => matches!(
            host_get_property(lease, b"__thawNativeIterator"),
            Value::Bool(true)
        ),
        _ => false,
    }
}

/// Whether `value` is any native byte view (Buffer, Uint8Array, ArrayBuffer or DataView).
#[no_mangle]
pub extern "C" fn thaw_json_is_bytes(value: *const Value) -> u8 {
    u8::from(matches!(unsafe { value.as_ref() }, Some(Value::Bytes(_))))
}

/// Whether `value` is a byte view that is detached or out of bounds (its typed-array / DataView methods then throw).
#[no_mangle]
pub extern "C" fn thaw_json_bytes_unusable(value: *const Value) -> u8 {
    u8::from(match unsafe { value.as_ref() } {
        Some(Value::Bytes(bytes)) => (unsafe { thaw_bytes_console_info(bytes.record, 6.0) }) != 0.0,
        _ => false,
    })
}

/// Whether `value` holds a BigInt (a cheap check for the `any` arithmetic dispatch).
#[no_mangle]
pub extern "C" fn thaw_json_is_bigint(value: *const Value) -> u8 {
    u8::from(match unsafe { value.as_ref() } {
        Some(Value::BigInt(_)) => true,
        // A BigInt held by thaw-js.
        Some(Value::Host(lease)) => host_query(lease, 0).as_deref() == Some("bigint"),
        _ => false,
    })
}

/// A dynamic value that `for...of` can never iterate: a number, boolean,
/// BigInt, null/undefined, or a plain object that is neither a Buffer nor a
/// Map/Set carrier. Arrays and strings (and live hosts) iterate.
#[no_mangle]
pub extern "C" fn thaw_json_is_not_iterable(value: *const Value) -> u8 {
    let Some(value) = (unsafe { value.as_ref() }) else {
        return 1;
    };
    match value {
        Value::Array(_) | Value::String(_) | Value::Wtf8(_) | Value::Host(_) => 0,
        Value::Null | Value::Bool(_) | Value::Number(_) | Value::BigInt(_) => 1,
        // An ArrayBuffer / DataView has no iterator.
        Value::Bytes(bytes) => u8::from(matches!(bytes.kind(), 1 | 2)),
        Value::Object(object) => {
            let fields = shared_object_ref(object);
            let carrier = fields.contains_key(b"__thaw_map_entries__".as_slice())
                || fields.contains_key(b"__thaw_set_values__".as_slice());
            u8::from(!carrier && buffer_shape_legacy(value) == 0)
        }
    }
}

/// The right operand of `in` that is not an object: null, undefined, boolean,
/// number, BigInt or string. Node throws a TypeError for these instead of
/// answering `false`. Arrays, objects and live hosts are objects.
#[no_mangle]
pub unsafe extern "C" fn thaw_json_is_primitive_operand(value: *const Value) -> u8 {
    if unsafe { thaw_json_is_nullish(value) } != 0 {
        return 1;
    }
    match unsafe { value.as_ref() } {
        // A Json copy of an Error is an object.
        Some(value) if error_ref(value).is_some() => 0,
        None
        | Some(
            Value::Null
            | Value::Bool(_)
            | Value::Number(_)
            | Value::BigInt(_)
            | Value::String(_)
            | Value::Wtf8(_),
        ) => 1,
        Some(Value::Array(_) | Value::Object(_) | Value::Host(_) | Value::Bytes(_)) => 0,
    }
}

/// Recognize a trusted native or graph Date wrapper, or a live Host value
/// with a genuine Date internal slot. A plain user `{timestamp: ...}` object
/// is not enough to establish Date origin.
#[no_mangle]
pub extern "C" fn thaw_json_is_date_shape(value: *const Value) -> u8 {
    let Some(value) = (unsafe { value.as_ref() }) else {
        return 0;
    };
    if let Value::Host(lease) = value {
        return u8::from(host_query(lease, 12).as_deref() == Some("1"));
    }
    if !is_branded_wrapper(value) || is_graph_plain_object(value) {
        return 0;
    }
    let Value::Object(object) = value else {
        return 0;
    };
    // A NaN/out-of-range `timestamp` (`new Date(NaN)`, an *invalid* but
    // still real Date -- `real Date.prototype.toJSON`/`instanceof Date`
    // both still recognize it as a Date, just one whose every field
    // getter returns `NaN`) can't be stored as a plain JSON `Number`
    // (`serde_json::Number` structurally cannot hold a non-finite `f64`)
    // -- it's wrapped in the same `$__thaw_non_finite$` sentinel every
    // other non-finite `f64` written into a `Json` value gets
    // (`non_finite_number`, this same file). Without also matching that
    // shape here, an invalid Date silently stopped being recognized as
    // Date-shaped at all -- confirmed via a real probe: `(new Date(NaN)
    // as any) instanceof Date` gave `false` instead of real JS's `true`.
    let object = shared_object_ref(object);
    let is_timestamp = |field: Option<&Value>| {
        matches!(field, Some(Value::Number(_)))
            || field.is_some_and(|field| non_finite_number(field).is_some())
    };
    u8::from(object.len() == 1 && is_timestamp(object.get(b"timestamp".as_slice()).map(|v| &**v)))
}

/// Apply a Date setter's already-computed clipped time to the original
/// receiver. A `Json::Host` Date must mutate its JS internal slot; assigning
/// an ordinary `timestamp` property would leave aliases unchanged.
#[no_mangle]
pub extern "C" fn thaw_json_date_set_timestamp(value: *mut Value, timestamp: f64) -> f64 {
    if thaw_json_is_date_shape(value.cast_const()) == 0 {
        if HOST_ERROR.with(|error| error.borrow().is_none()) {
            set_host_error("\u{1}TypeError\u{1}Date method called on a non-Date value".into());
        }
        return f64::NAN;
    }
    let Some(value) = (unsafe { value.as_mut() }) else {
        return f64::NAN;
    };
    if let Value::Host(lease) = value {
        let Some(ops) = HOST_OPERATIONS.with(|slot| slot.get()) else {
            set_host_error("Host operations unavailable".into());
            return f64::NAN;
        };
        let result = without_typed_decode_scope(|| (ops.date_set)(lease.handle, timestamp));
        if !result.error.is_null() {
            let error = to_str(result.error);
            unsafe { thaw_arena::destroy_string(result.error.cast_mut()) };
            set_host_error(error);
            return f64::NAN;
        }
        if result.value.is_null() {
            set_host_error("Host Date setter returned no value".into());
            return f64::NAN;
        }
        let actual = javascript_string_to_number(&to_str(result.value));
        unsafe { thaw_arena::destroy_string(result.value.cast_mut()) };
        return actual;
    }
    if let Some(mut fields) = value.as_object_mut() {
        fields.insert(b"timestamp".to_vec(), (number_value(timestamp)).into());
        return timestamp;
    }
    set_host_error("\u{1}TypeError\u{1}Date method called on a non-Date value".into());
    f64::NAN
}

/// Extracts the millisecond timestamp from the `{"timestamp": N}` shape
/// `thaw_json_is_date_shape` recognizes -- including a non-finite one
/// wrapped in the `$__thaw_non_finite$` sentinel (see that function's
/// own doc comment). Any other shape (a caller that didn't check first,
/// or a genuinely malformed value): `NaN`, matching how this file
/// already degrades other malformed/absent numeric reads.
#[no_mangle]
pub extern "C" fn thaw_json_date_timestamp(value: *const Value) -> f64 {
    let Some(value) = (unsafe { value.as_ref() }) else {
        return f64::NAN;
    };
    if thaw_json_is_date_shape(value as *const Value) == 0 {
        if HOST_ERROR.with(|error| error.borrow().is_none()) {
            set_host_error("\u{1}TypeError\u{1}Date method called on a non-Date value".into());
        }
        return f64::NAN;
    }
    if let Value::Host(lease) = value {
        return host_query(lease, 13)
            .map(|text| javascript_string_to_number(&text))
            .unwrap_or(f64::NAN);
    }
    let Some(field) = value
        .as_object()
        .and_then(|fields| fields.get(b"timestamp".as_slice()))
    else {
        return f64::NAN;
    };
    if let Some(non_finite) = non_finite_number(field) {
        return non_finite;
    }
    field.as_f64().unwrap_or(f64::NAN)
}

// The same `$__thaw_napi_undefined$`-tagged sentinel object
// `is_napi_undefined` recognizes, freshly constructed. Historically only
// produced by native-callback-argument marshaling
// (`compile_napi_undefined_json`, thaw-llvm); `thaw_json_get`/
// `thaw_json_index` also reach for it now for a genuinely *missing*
// key/index -- distinguishing that case from an explicit `null`, which
// stays real `Value::Null` (untouched by this function).
thread_local! {
    /// Names of functions that crossed a compiled-result boundary as the undefined sentinel
    /// (JSON data has no function values); only `console.log` consults it to print
    /// `[Function: name]`. Keyed by sentinel identity, cleared when an identity is reused.
    static SENTINEL_FUNCTION_NAMES: RefCell<std::collections::HashMap<usize, String>> =
        RefCell::new(std::collections::HashMap::new());
    /// Accessor-property sentinels (`[Getter]`, `[Setter]`, `[Getter/Setter]`) by identity.
    static SENTINEL_ACCESSOR_LABELS: RefCell<std::collections::HashMap<usize, &'static str>> =
        RefCell::new(std::collections::HashMap::new());
}

fn napi_undefined_value() -> Value {
    let mut fields = Fields::new();
    fields.insert(
        b"$__thaw_napi_undefined$".to_vec(),
        (Value::Bool(true)).into(),
    );
    let value = brand_internal_value(Value::shared_object(fields));
    if let Some(identity) = object_identity_key(&value) {
        SENTINEL_FUNCTION_NAMES.with(|names| {
            names.borrow_mut().remove(&identity);
        });
    }
    value
}

/// `[Function: name]` node for a label `"<kind><name>"` (`f` function, `a` async,
/// `g` generator, `A` async generator; an empty name is anonymous).
fn function_label_node(label: &str) -> crate::inspect::Node {
    use crate::inspect::FnKind;
    let mut chars = label.chars();
    let kind = match chars.next() {
        Some('a') => FnKind::Async,
        Some('g') => FnKind::Generator,
        Some('A') => FnKind::AsyncGenerator,
        _ => FnKind::Function,
    };
    crate::inspect::Node::Function {
        name: chars.as_str().to_string(),
        kind,
    }
}

thread_local! {
    /// Closure entry code pointer -> NUL-terminated label (`"<kind><name>"`, a static
    /// string owned by the compiled program) registered where the function value is created.
    static FUNCTION_LABELS: RefCell<std::collections::HashMap<usize, usize>> =
        RefCell::new(std::collections::HashMap::new());
}

/// Names the function whose closure is `closure` (`console.log` prints it as `[Function: name]`).
///
/// # Safety
/// `closure` is a compiled closure (entry code pointer at offset 0); `label` is a
/// NUL-terminated string that outlives the program.
#[no_mangle]
pub unsafe extern "C" fn thaw_function_name_set(closure: *const u8, label: *const c_char) {
    if closure.is_null() || label.is_null() {
        return;
    }
    let code = unsafe { (closure as *const usize).read() };
    FUNCTION_LABELS.with(|labels| {
        labels.borrow_mut().insert(code, label as usize);
    });
}

/// The label registered for the function at `closure` (`"<kind><name>"`, owned by the compiled
/// program), or null. Lets the JS wrapper of a function stored in a `Json`/`any` value
/// carry the same name and kind.
///
/// # Safety
/// `closure` is null or a compiled closure (entry code pointer at offset 0).
#[no_mangle]
pub unsafe extern "C" fn thaw_function_label_for(closure: *const u8) -> *const c_char {
    if closure.is_null() {
        return std::ptr::null();
    }
    let code = unsafe { (closure as *const usize).read() };
    FUNCTION_LABELS
        .with(|labels| labels.borrow().get(&code).copied())
        .map_or(std::ptr::null(), |label| label as *const c_char)
}

fn closure_function_label(closure: *const u8) -> String {
    if closure.is_null() {
        return "f".to_string();
    }
    let code = unsafe { (closure as *const usize).read() };
    FUNCTION_LABELS
        .with(|labels| labels.borrow().get(&code).copied())
        .map(|label| {
            unsafe { std::ffi::CStr::from_ptr(label as *const c_char) }
                .to_string_lossy()
                .into_owned()
        })
        .unwrap_or_else(|| "f".to_string())
}

/// A function nested in a printed value: the sentinel the inspector renders as its label.
#[no_mangle]
pub extern "C" fn thaw_json_function_sentinel(closure: *const u8) -> *mut Value {
    leak(function_sentinel_value(&closure_function_label(closure)))
}

fn function_sentinel_value(name: &str) -> Value {
    let value = napi_undefined_value();
    if let Some(identity) = object_identity_key(&value) {
        SENTINEL_FUNCTION_NAMES.with(|names| {
            names.borrow_mut().insert(identity, name.to_string());
        });
    }
    value
}

/// An accessor property in a `console.log` value: Node prints its kind instead of calling it.
/// `kind` is 1 (getter only), 2 (setter only) or 3 (both).
#[no_mangle]
pub extern "C" fn thaw_json_accessor_sentinel(kind: u8) -> *mut Value {
    let label = match kind {
        1 => "[Getter]",
        2 => "[Setter]",
        _ => "[Getter/Setter]",
    };
    let value = napi_undefined_value();
    if let Some(identity) = object_identity_key(&value) {
        SENTINEL_ACCESSOR_LABELS.with(|labels| {
            labels.borrow_mut().insert(identity, label);
        });
    }
    leak(value)
}

fn sentinel_accessor_label(value: &Value) -> Option<&'static str> {
    let identity = object_identity_key(value)?;
    SENTINEL_ACCESSOR_LABELS.with(|labels| labels.borrow().get(&identity).copied())
}

fn sentinel_function_name(value: &Value) -> Option<String> {
    let identity = object_identity_key(value)?;
    SENTINEL_FUNCTION_NAMES.with(|names| names.borrow().get(&identity).cloned())
}

const JIT_DICTIONARY_TYPE_ERROR: &[u8] =
    b"\x01TypeError\x01Cannot convert undefined or null to object\0";
const JIT_DICTIONARY_DELETE_ERROR: &[u8] = b"\x01TypeError\x01Cannot delete property\0";
const JIT_DICTIONARY_ENTRIES_ERROR: &[u8] =
    b"\x01TypeError\x01Iterator value is not an entry object\0";
const JIT_DICTIONARY_ASSIGN_ERROR: &[u8] =
    b"\x01TypeError\x01Cannot assign to read only property\0";

fn jit_dictionary_error(error: *mut *const c_char, message: &'static [u8]) {
    if !error.is_null() {
        unsafe { error.write(message.as_ptr().cast()) };
    }
}

#[no_mangle]
pub extern "C" fn thaw_jit_dictionary_get(
    kind: u8,
    object: *mut Value,
    key: *const c_char,
    present: *mut u8,
    error: *mut *const c_char,
) -> f64 {
    if object.is_null() || unsafe { thaw_json_is_nullish(object) } != 0 {
        jit_dictionary_error(error, JIT_DICTIONARY_TYPE_ERROR);
        return 0.0;
    }
    let value = thaw_json_get(object, key);
    if !present.is_null() {
        let state = if is_napi_undefined(unsafe { &*value }) {
            0
        } else if matches!(unsafe { &*value }, Value::Null) {
            2
        } else {
            1
        };
        unsafe { present.write(state) };
    }
    let result = match kind % 3 {
        0 => thaw_json_as_number(value),
        1 => f64::from(thaw_json_as_bool(value)),
        2 => f64::from_bits(thaw_json_as_string(value) as usize as u64),
        _ => 0.0,
    };
    unsafe { thaw_json_destroy(value) };
    result
}

#[no_mangle]
pub extern "C" fn thaw_jit_dictionary_mutate(
    kind: u8,
    object: *mut Value,
    key: *const c_char,
    value: f64,
    error: *mut *const c_char,
) -> f64 {
    if object.is_null() || unsafe { thaw_json_is_nullish(object) } != 0 {
        jit_dictionary_error(error, JIT_DICTIONARY_TYPE_ERROR);
        return 0.0;
    }
    if kind <= 2 && !object_writable(object, &to_key(key)) {
        jit_dictionary_error(error, JIT_DICTIONARY_ASSIGN_ERROR);
        return 0.0;
    }
    match kind {
        0 => thaw_json_object_set_number(object, key, value),
        1 => thaw_json_object_set_bool(object, key, (value != 0.0).into()),
        2 => thaw_json_object_set_string(object, key, value.to_bits() as usize as *const c_char),
        3 => return f64::from(thaw_json_object_delete(object, key)),
        4 => {
            if thaw_json_object_delete(object, key) == 0 {
                jit_dictionary_error(error, JIT_DICTIONARY_DELETE_ERROR);
            }
            return 1.0;
        }
        _ => return 0.0,
    }
    value
}

#[no_mangle]
/// # Safety
///
/// For operations `0` through `7`, `object` must point to a valid JSON value;
/// operation `0` also requires `key` to point to a valid NUL-terminated
/// string. Operations `1` through `7` return an arena-backed array handle.
/// For operations `8` through `10`, `object` must be such an array handle.
/// For operation `11`, `object` and `key` must point to valid JSON values.
/// Operation `12` ignores both pointers and creates an empty object. Operation
/// `13` returns an object's enumerable-key count. Operation `14` interprets
/// `key` as an encoded numeric index and returns that ordered key as a string.
/// Operation `23` implements the prototype-aware `in` predicate. Errors are
/// returned as a tagged TypeError pointer through `error`.
pub unsafe extern "C" fn thaw_jit_dictionary_query(
    operation: u8,
    object: *mut Value,
    key: *const c_char,
    error: *mut *const c_char,
) -> f64 {
    if (operation <= 7 || operation == 23)
        && (object.is_null() || unsafe { thaw_json_is_nullish(object) } != 0)
    {
        jit_dictionary_error(error, JIT_DICTIONARY_TYPE_ERROR);
        return 0.0;
    }
    if matches!(operation, 8..=11) && object.is_null() {
        jit_dictionary_error(error, JIT_DICTIONARY_TYPE_ERROR);
        return 0.0;
    }
    if operation == 11 && unsafe { thaw_json_is_nullish(object) } != 0 {
        jit_dictionary_error(error, JIT_DICTIONARY_TYPE_ERROR);
        return 0.0;
    }
    match operation {
        0 => f64::from(unsafe { thaw_json_has_own(object, key) }),
        23 => {
            if unsafe { thaw_json_is_object_like(object) } == 0 {
                jit_dictionary_error(error, JIT_DICTIONARY_TYPE_ERROR);
                return 0.0;
            }
            f64::from(thaw_json_has(object, key))
        }
        1 => f64::from_bits(wrap_array_handle(unsafe { thaw_json_keys(object) }) as usize as u64),
        2 => f64::from_bits(
            wrap_array_handle(unsafe { thaw_json_number_values(object) }) as usize as u64,
        ),
        3 => f64::from_bits(
            wrap_array_handle(unsafe { thaw_json_bool_values(object) }) as usize as u64,
        ),
        4 => f64::from_bits(
            wrap_array_handle(unsafe { thaw_json_string_values(object) }) as usize as u64,
        ),
        5 => f64::from_bits(
            wrap_array_handle(unsafe { thaw_json_number_entries(object) }) as usize as u64,
        ),
        6 => f64::from_bits(
            wrap_array_handle(unsafe { thaw_json_bool_entries(object) }) as usize as u64,
        ),
        7 => f64::from_bits(
            wrap_array_handle(unsafe { thaw_json_string_entries(object) }) as usize as u64,
        ),
        8 => {
            let result = unsafe {
                thaw_json_object_from_number_entries(
                    unwrap_array_handle(object.cast()),
                    unwrap_array_presence(object.cast()),
                )
            };
            if thaw_json_take_from_entries_error() != 0 {
                jit_dictionary_error(error, JIT_DICTIONARY_ENTRIES_ERROR);
                unsafe { thaw_json_destroy(result) };
                return 0.0;
            }
            f64::from_bits(result as usize as u64)
        }
        9 => {
            let result = unsafe {
                thaw_json_object_from_bool_entries(
                    unwrap_array_handle(object.cast()),
                    unwrap_array_presence(object.cast()),
                )
            };
            if thaw_json_take_from_entries_error() != 0 {
                jit_dictionary_error(error, JIT_DICTIONARY_ENTRIES_ERROR);
                unsafe { thaw_json_destroy(result) };
                return 0.0;
            }
            f64::from_bits(result as usize as u64)
        }
        10 => {
            let result = unsafe {
                thaw_json_object_from_string_entries(
                    unwrap_array_handle(object.cast()),
                    unwrap_array_presence(object.cast()),
                )
            };
            if thaw_json_take_from_entries_error() != 0 {
                jit_dictionary_error(error, JIT_DICTIONARY_ENTRIES_ERROR);
                unsafe { thaw_json_destroy(result) };
                return 0.0;
            }
            f64::from_bits(result as usize as u64)
        }
        11 => {
            let result = unsafe { thaw_json_object_assign(object, key.cast()) };
            if thaw_json_take_assign_error() != 0 {
                jit_dictionary_error(error, JIT_DICTIONARY_ASSIGN_ERROR);
            }
            f64::from_bits(result as usize as u64)
        }
        12 => f64::from_bits(thaw_json_object_new() as usize as u64),
        13 => unsafe { object.as_ref() }.map_or(0.0, |value| match value {
            Value::Object(fields) => shared_object_ref(fields).len() as f64,
            _ => 0.0,
        }),
        14 => {
            let index = f64::from_bits(key as usize as u64);
            let Some(index) = (index.is_finite() && index >= 0.0 && index.fract() == 0.0)
                .then_some(index as usize)
            else {
                return 0.0;
            };
            let Some(Value::Object(fields)) = (unsafe { object.as_ref() }) else {
                return 0.0;
            };
            let Some((key, _)) = ordered_object_fields_shared(fields).into_iter().nth(index) else {
                return 0.0;
            };
            f64::from_bits(thaw_arena::owned_string(key) as usize as u64)
        }
        // Set composition/predicates (15-21): `object` is the receiver and
        // `key` carries the *other* object pointer. Only the key sets
        // matter (a JIT `Set` is a string-keyed dictionary).
        15..=18 => {
            let receiver = unsafe { object.as_ref() };
            let other = unsafe { key.cast::<Value>().as_ref() };
            let (Some(Value::Object(receiver)), Some(Value::Object(other))) = (receiver, other)
            else {
                return 0.0;
            };
            let receiver = shared_object_ref(receiver);
            let other = shared_object_ref(other);
            let mut fields = Fields::new();
            match operation {
                15 => {
                    for (key, value) in receiver {
                        fields.insert(key.clone(), value.clone());
                    }
                    for (key, value) in other {
                        fields.insert(key.clone(), value.clone());
                    }
                }
                16 => {
                    for (key, value) in receiver {
                        if other.contains_key(key) {
                            fields.insert(key.clone(), value.clone());
                        }
                    }
                }
                17 => {
                    for (key, value) in receiver {
                        if !other.contains_key(key) {
                            fields.insert(key.clone(), value.clone());
                        }
                    }
                }
                _ => {
                    for (key, value) in receiver {
                        if !other.contains_key(key) {
                            fields.insert(key.clone(), value.clone());
                        }
                    }
                    for (key, value) in other {
                        if !receiver.contains_key(key) {
                            fields.insert(key.clone(), value.clone());
                        }
                    }
                }
            }
            f64::from_bits(leak(Value::shared_object(fields)) as usize as u64)
        }
        19..=21 => {
            let receiver = unsafe { object.as_ref() };
            let other = unsafe { key.cast::<Value>().as_ref() };
            let (Some(Value::Object(receiver)), Some(Value::Object(other))) = (receiver, other)
            else {
                return 0.0;
            };
            let receiver = shared_object_ref(receiver);
            let other = shared_object_ref(other);
            let result = match operation {
                19 => receiver.keys().all(|key| other.contains_key(key)),
                20 => other.keys().all(|key| receiver.contains_key(key)),
                _ => receiver.keys().all(|key| !other.contains_key(key)),
            };
            f64::from(result)
        }
        // `new Set(stringIterable)` (22): `object` is a JIT array value.
        // Its bits are either a tagged raw buffer (`buffer | 1`) or a
        // handle cell holding the buffer pointer (see thaw-jit's
        // `array_data`). Build a string-keyed dictionary from its elements.
        22 => {
            const ARRAY_RESULT_TAG: usize = 1;
            let bits = object as usize;
            let buffer = if bits & ARRAY_RESULT_TAG != 0 {
                (bits & !ARRAY_RESULT_TAG) as *const u8
            } else {
                let handle = bits as *const *const u8;
                if handle.is_null() {
                    return 0.0;
                }
                unsafe { handle.read() }
            };
            if buffer.is_null() {
                return 0.0;
            }
            let length = unsafe { buffer.cast::<i64>().read() }.max(0) as usize;
            let slots = unsafe { buffer.add(8) }.cast::<*const std::ffi::c_char>();
            let mut fields = Fields::new();
            for index in 0..length {
                let pointer = unsafe { slots.add(index).read() };
                let key = if pointer.is_null() {
                    Vec::new()
                } else {
                    to_key(pointer)
                };
                fields.insert(key.clone(), (utf8_or_wtf8(key)).into());
            }
            f64::from_bits(leak(Value::shared_object(fields)) as usize as u64)
        }
        _ => 0.0,
    }
}

#[no_mangle]
pub extern "C" fn thaw_json_array_new() -> *mut Value {
    thaw_json_track_arena_owned_root(leak(Value::shared_array(Vec::new())))
}

#[no_mangle]
/// # Safety
///
/// `value` must be null or point to a valid JSON `Value`.
pub unsafe extern "C" fn thaw_json_is_array(value: *const Value) -> u8 {
    match unsafe { value.as_ref() } {
        Some(Value::Host(lease)) => u8::from(host_query(lease, 4).as_deref() == Some("1")),
        Some(value) => u8::from(matches!(value, Value::Array(_))),
        None => 0,
    }
}

/// Deepest nesting `thaw_json_is_plain_tree` accepts (a cycle recurses until it trips this: the engine path
/// then reports it as real `JSON.stringify` does).
const PLAIN_TREE_DEPTH: usize = 200;

/// Whether `value` is pure JSON data: null, booleans, finite numbers exactly representable as JS numbers, strings,
/// and arrays/objects of those, with no prototype, hole, brand, hidden key, `toJSON`, symbol or internal key, host
/// lease, bigint, bytes or lone-surrogate string anywhere. For such a tree the native writer and the engine's
/// `JSON.stringify` agree, so the compiler may use the native one; everything else keeps the engine path.
fn plain_tree(value: &Value, depth: usize) -> bool {
    if depth > PLAIN_TREE_DEPTH {
        return false;
    }
    match value {
        Value::Null | Value::Bool(_) => true,
        // a framed Error is carried as a string and serializes as its own properties
        Value::String(text) => !text.as_bytes().starts_with(&[1]),
        Value::Number(number) => number.as_f64().is_some_and(|f| {
            // a float prints as `Number::toString` (`js_number_text`; -0 is `0`); a 64-bit integer above 2^53 prints
            // exactly here and rounded in JS, so it is left to the engine
            f.is_finite() && (number.is_f64() || f.abs() <= 9_007_199_254_740_991.0)
        }),
        Value::Array(items) => {
            let identity = Rc::as_ptr(items) as usize;
            let tabled = PROTOTYPES.with(|t| t.borrow().contains_key(&identity))
                || ARRAY_HOLES.with(|t| t.borrow().contains_key(&identity))
                || WRAPPER_BRANDS.with(|t| t.borrow().contains(&identity));
            !tabled
                && shared_array_ref(items)
                    .iter()
                    .all(|item| plain_tree(item, depth + 1))
        }
        Value::Object(fields) => {
            let identity = Rc::as_ptr(fields) as usize;
            let tabled = PROTOTYPES.with(|t| t.borrow().contains_key(&identity))
                || WRAPPER_BRANDS.with(|t| t.borrow().contains(&identity))
                || DETACHED_HANDLE_MARKERS.with(|t| t.borrow().contains(&identity))
                || HIDDEN_KEYS.with(|t| {
                    t.borrow()
                        .iter()
                        .any(|(object, _)| std::ptr::eq(object.as_ptr(), Rc::as_ptr(fields)))
                });
            !tabled
                && date_iso_string(value).is_none()
                && shared_object_ref(fields).iter().all(|(key, item)| {
                    !is_private_slot_key(key)
                        && !is_symbol_key_wire(key)
                        && !key.starts_with(b"__thaw")
                        && !key.starts_with(b"$__thaw")
                        && key.as_slice() != b"toJSON"
                        && plain_tree(item, depth + 1)
                })
        }
        Value::BigInt(_) | Value::Wtf8(_) | Value::Host(_) | Value::Bytes(_) => false,
    }
}

#[no_mangle]
/// # Safety
///
/// `value` must be null or point to a valid JSON `Value`.
pub unsafe extern "C" fn thaw_json_is_plain_tree(value: *const Value) -> u8 {
    u8::from(unsafe { value.as_ref() }.is_some_and(|value| plain_tree(value, 0)))
}

/// Compact text of a tree `plain_tree` accepted, written straight from the container (no copy of the tree,
/// unlike the general `ordered_json_*` path): array-index keys first in ascending order, then the rest in
/// insertion order, as `JSON.stringify` orders them.
fn write_plain(value: &Value, out: &mut Vec<u8>) {
    match value {
        Value::Array(items) => {
            out.push(b'[');
            for (index, item) in shared_array_ref(items).iter().enumerate() {
                if index > 0 {
                    out.push(b',');
                }
                write_plain(item, out);
            }
            out.push(b']');
        }
        Value::Object(fields) => {
            let fields = shared_object_ref(fields);
            // no array-index key: insertion order is the output order, so no ordered copy is built
            if !fields.keys().any(|key| array_index_key(key).is_some()) {
                out.push(b'{');
                for (index, (key, item)) in fields.iter().enumerate() {
                    if index > 0 {
                        out.push(b',');
                    }
                    write_json_string(key, out);
                    out.push(b':');
                    write_plain(item, out);
                }
                out.push(b'}');
                return;
            }
            out.push(b'{');
            for (index, (key, item)) in ordered_object_fields(fields).into_iter().enumerate() {
                if index > 0 {
                    out.push(b',');
                }
                write_json_string(key, out);
                out.push(b':');
                write_plain(item, out);
            }
            out.push(b'}');
        }
        // scalars: the general writer (no container, no host, so no ancestor or error state is involved)
        other => write_json_value(other, out, None, 0),
    }
}

#[no_mangle]
/// `JSON.stringify(value)` for a value `thaw_json_is_plain_tree` accepted.
///
/// # Safety
///
/// `value` must point to a valid JSON `Value` for which `thaw_json_is_plain_tree` returned 1.
pub unsafe extern "C" fn thaw_json_stringify_plain(value: *const Value) -> *const c_char {
    let mut output = Vec::new();
    write_plain(unsafe { &*value }, &mut output);
    CString::new(output).unwrap_or_default().into_raw()
}

/// Appends the JSON text of a compiled string.
///
/// # Safety
/// `value` must be a string built by compiled code.
unsafe fn write_native_string(value: *const c_char, out: &mut Vec<u8>) {
    // an Error is carried as a string and serializes as its own properties: convert it as a stored field is
    // SAFETY: the caller's contract.
    if unsafe { *value } == 1 {
        let text = thaw_json_stringify_public(&mut string_value(value));
        // SAFETY: a NUL-terminated result of the line above.
        out.extend_from_slice(unsafe { CStr::from_ptr(text) }.to_bytes());
        return;
    }
    // SAFETY: the caller's contract; the string's registered length keeps embedded NULs.
    let bytes = unsafe { thaw_arena::NativeStr::from_ptr(value) }.to_bytes();
    write_plain(&utf8_or_wtf8(bytes.to_vec()), out);
}

/// `JSON.stringify` of a string: its quoted, escaped JSON text.
///
/// # Safety
/// `value` must be a string built by compiled code.
#[no_mangle]
pub unsafe extern "C" fn thaw_json_quote(value: *const c_char) -> *const c_char {
    let mut output = Vec::new();
    // SAFETY: the caller's contract.
    unsafe { write_native_string(value, &mut output) };
    CString::new(output).unwrap_or_default().into_raw()
}

/// `JSON.stringify` of a native `number[]` (kind 0), `string[]` (1) or `boolean[]` (2); holes are `null`.
///
/// # Safety
/// `array` is a compiled array's data (length, then 8-byte slots of the kind) and `presence` its mask or null.
#[no_mangle]
pub unsafe extern "C" fn thaw_json_scalar_array(
    array: *const u8,
    presence: *const u8,
    kind: f64,
) -> *const c_char {
    let mut output = vec![b'['];
    // SAFETY: the caller's contract, here and for the slots below.
    let length = unsafe { array.cast::<u64>().read() as usize };
    for index in 0..length {
        if index != 0 {
            output.push(b',');
        }
        let slot = unsafe { array.add(8 + index * 8) };
        if !native_array_slot_present(presence, index) {
            output.extend_from_slice(b"null");
        } else if kind == 0.0 {
            let number = unsafe { slot.cast::<f64>().read_unaligned() };
            // NaN and Infinity are `null`
            let value = if number.is_finite() {
                number_value(number)
            } else {
                Value::Null
            };
            write_plain(&value, &mut output);
        } else if kind == 1.0 {
            let text = unsafe { slot.cast::<*const c_char>().read_unaligned() };
            if text.is_null() {
                output.extend_from_slice(b"null");
            } else {
                unsafe { write_native_string(text, &mut output) };
            }
        } else {
            output.extend_from_slice(if unsafe { slot.read() } != 0 {
                b"true"
            } else {
                b"false"
            });
        }
    }
    output.push(b']');
    CString::new(output).unwrap_or_default().into_raw()
}

/// Native array presence uses null for dense arrays and a `[length][state...]`
/// mask otherwise. State zero is a hole; states one and two are present.
fn native_array_slot_present(presence: *const u8, index: usize) -> bool {
    if presence.is_null() {
        return true;
    }
    let mask_len = unsafe { presence.cast::<u64>().read() as usize };
    index >= mask_len || unsafe { presence.add(8 + index).read() } != 0
}

fn flatten_json_value(value: Value, depth: usize, out: &mut Vec<Slot>) {
    match value {
        Value::Array(items) if depth > 0 => {
            let elements = shared_array_ref(&items);
            for (index, item) in elements.iter().enumerate() {
                if array_has_index(&items, index) {
                    flatten_json_value((**item).clone(), depth - 1, out);
                }
            }
        }
        // A host-owned array (a live view of a native array, or a JS array) flattens like a
        // plain one; holes are skipped.
        Value::Host(lease) if depth > 0 && host_query(&lease, 4).as_deref() == Some("1") => {
            let length = match host_get_property(&lease, b"length") {
                Value::Number(number) => number.as_u64().unwrap_or(0) as usize,
                _ => 0,
            };
            for index in 0..length {
                let key = index.to_string();
                if host_property_predicate(&lease, key.as_bytes(), 0) {
                    flatten_json_value(host_get_property(&lease, key.as_bytes()), depth - 1, out);
                }
            }
        }
        other => out.push((other).into()),
    }
}

#[no_mangle]
/// `any[].flat(depth)` -- whether a `Json`-typed array element is itself
/// an array is only knowable at runtime, unlike a statically nested
/// `T[][]` (see `lower_array_flat_one`, thaw-hir), so this can't be
/// expressed as a compile-time unwrap-and-copy loop the way the concrete
/// case is. Only the array's own top level is the native `[len][Json
/// ptr...]` buffer -- everything nested is already a plain
/// `Value::Array` inside the boxed JSON tree, so flattening past the
/// first level is really just walking `serde_json::Value`.
///
/// # Safety
/// `array` must be null or point to a valid native `[length][Json
/// ptr...]` buffer (every slot a `*const Value`, `HirType::Json`'s
/// native array element width). `presence` must be null or point to the
/// matching native `[length][state...]` mask.
pub unsafe extern "C" fn thaw_any_array_flat(
    array: *const u8,
    presence: *const u8,
    depth: f64,
) -> *mut u8 {
    let depth = if depth.is_nan() || depth <= 0.0 {
        0
    } else if depth == f64::INFINITY {
        usize::MAX
    } else {
        depth as usize
    };
    let length = if array.is_null() {
        0
    } else {
        unsafe { array.cast::<u64>().read() as usize }
    };
    let mut out = Vec::with_capacity(length);
    for index in 0..length {
        if !native_array_slot_present(presence, index) {
            continue;
        }
        let element = unsafe {
            array
                .add(8 + index * 8)
                .cast::<*const Value>()
                .read_unaligned()
        };
        let value = if element.is_null() {
            Value::Null
        } else {
            unsafe { (*element).clone() }
        };
        flatten_json_value(value, depth, &mut out);
    }
    let buffer = thaw_arena::thaw_arena_alloc(8 + out.len() * 8, 8);
    unsafe {
        buffer.cast::<u64>().write(out.len() as u64);
        for (index, value) in out.into_iter().enumerate() {
            buffer
                .add(8 + index * 8)
                .cast::<*const Value>()
                .write_unaligned(leak(value.into_value()));
        }
    }
    buffer
}

#[no_mangle]
/// `Buffer.isBuffer(value)` for a `Json`-typed operand -- recognizes
/// the same `{"type":"Buffer","data":[...]}` shape `__thaw_json_
/// binary_replacer` (thaw-js) produces for a live Buffer/
/// TypedArray crossing into JSON, mirroring `json_array_or_buffer_
/// data`'s own check below (kept separate rather than shared, since
/// that one also needs to unwrap a plain array, which this doesn't).
///
/// # Safety
///
/// `value` must be null or point to a valid JSON `Value`.
pub unsafe extern "C" fn thaw_json_is_buffer(value: *const Value) -> u8 {
    let Some(value) = (unsafe { value.as_ref() }) else {
        return 0;
    };
    if let Value::Host(lease) = value {
        return u8::from(host_query(lease, 11).as_deref() == Some("1"));
    }
    if let Value::Bytes(bytes) = value {
        // ponytail: also serves `ArrayBuffer.isView`, so a Uint8Array/DataView counts; an ArrayBuffer does not
        return u8::from(bytes.kind() != 1);
    }
    // A `{"type":"Buffer","data":[...]}` object is plain data (Node's `Buffer.toJSON` output), not a Buffer.
    0
}

/// Whether a number[] request for `value` reads an ArrayBuffer's bytes (`thaw_json_to_number_array`)
/// rather than the per-element loop: thaw-js only, a host lease that is neither an array nor a Buffer
/// and whose op 31 answers its bytes. Any other value (a program with no JS engine included) answers 0.
///
/// # Safety
///
/// `value` must be null or point to a valid JSON `Value`.
#[no_mangle]
pub unsafe extern "C" fn thaw_json_is_host_arraybuffer(value: *const Value) -> u8 {
    if !engine_is_thaw_js() {
        return 0;
    }
    let Some(Value::Host(lease)) = (unsafe { value.as_ref() }) else {
        return 0;
    };
    if host_query(lease, 4).as_deref() == Some("1") {
        return 0;
    }
    // A Buffer/Uint8Array reads its bytes in one query (op 36) rather than one property read per element
    if host_query(lease, 11).as_deref() == Some("1") {
        return 1;
    }
    u8::from(host_query(lease, 31).is_some_and(|bytes| bytes != "null"))
}

/// `message` of a caught live Error for `console.log(error)`: with thaw-js, the text read when the error was
/// reported (host query 35, once), so the console never runs the getter a second time.
#[no_mangle]
pub extern "C" fn thaw_json_caught_error_message(value: *mut Value) -> *mut Value {
    if engine_is_thaw_js() {
        if let Some(Value::Host(lease)) = unsafe { value.as_ref() } {
            return leak(
                host_query(lease, 35).map_or(Value::Null, |text| Value::String(text.into())),
            );
        }
    }
    thaw_json_get(value, c"message".as_ptr())
}

#[no_mangle]
/// Returns whether a live Host value is an actual JavaScript Error-family instance.
/// Plain Json values and non-Host values are not authenticated as Errors.
///
/// # Safety
///
/// `value` must be null or point to a valid JSON `Value`.
pub unsafe extern "C" fn thaw_json_is_host_error_family(value: *const Value) -> u8 {
    match unsafe { value.as_ref() } {
        Some(Value::Host(lease)) => u8::from(host_query(lease, 22).as_deref() == Some("1")),
        _ => 0,
    }
}

#[no_mangle]
/// # Safety
///
/// `value` must be null or point to a valid JSON `Value`.
pub unsafe extern "C" fn thaw_json_is_null(value: *const Value) -> u8 {
    match unsafe { value.as_ref() } {
        Some(Value::Host(lease)) => u8::from(host_query(lease, 7).as_deref() == Some("1")),
        Some(value) => u8::from(value.is_null()),
        None => 0,
    }
}

#[no_mangle]
/// V8's TypeError text for a property access through a nullish `any` receiver:
/// `Cannot read properties of null (reading 'k')` / `Cannot set properties of undefined (setting 'k')`.
///
/// # Safety
///
/// `value` must be null or a valid JSON `Value`; `key` a NUL-terminated string.
pub unsafe extern "C" fn thaw_json_nullish_access_message(
    value: *const Value,
    key: *const c_char,
    setting: u8,
) -> *const c_char {
    let kind = if unsafe { thaw_json_is_null(value) } != 0 {
        "null"
    } else {
        "undefined"
    };
    let key = if key.is_null() {
        String::new()
    } else {
        wtf8_to_string(unsafe { CStr::from_ptr(key) }.to_bytes())
    };
    let (action, preposition) = if setting != 0 {
        ("set", "setting")
    } else {
        ("read", "reading")
    };
    thaw_arena::owned_string(format!(
        "Cannot {action} properties of {kind} ({preposition} '{key}')"
    ))
}

#[no_mangle]
/// Backs `typeof json === "undefined"`/strict `=== undefined` for a
/// `Json` value -- the napi-undefined sentinel
/// (`napi_undefined_value`), checked by `is_napi_undefined`'s exact
/// value test (the sentinel key must map to `true`, not merely be
/// present), matching the Rust-side predicate every other consumer uses.
///
/// # Safety
///
/// `value` must be null or point to a valid JSON `Value`.
pub unsafe extern "C" fn thaw_json_is_undefined(value: *const Value) -> u8 {
    if value.is_null() {
        return 0;
    }
    if let Value::Host(lease) = unsafe { &*value } {
        return u8::from(host_query(lease, 5).as_deref() == Some("1"));
    }
    u8::from(is_napi_undefined(unsafe { &*value }))
}

#[no_mangle]
/// Backs `json == null`/`json == undefined` (loose equality, which in
/// real JS means "is either `null` or `undefined`, full stop" -- no
/// other coercion applies). Real `null` and a genuinely-missing key/
/// index (now the napi-undefined sentinel, see `napi_undefined_value`)
/// both count.
///
/// # Safety
///
/// `value` must be null or point to a valid JSON `Value`.
pub unsafe extern "C" fn thaw_json_is_nullish(value: *const Value) -> u8 {
    if value.is_null() {
        return 0;
    }
    let value = unsafe { &*value };
    if let Value::Host(lease) = value {
        return u8::from(host_query(lease, 6).as_deref() == Some("1"));
    }
    (matches!(value, Value::Null) || is_napi_undefined(value)).into()
}

/// `value instanceof Object`: as [`thaw_json_is_object_like`], but an `Object.create(null)` object (a
/// `querystring.parse` result) has no `Object.prototype` in its chain.
///
/// # Safety
/// `value` must be null or point to a valid JSON `Value`.
#[no_mangle]
pub unsafe extern "C" fn thaw_json_instanceof_object(value: *const Value) -> u8 {
    if let Some(Value::Object(fields)) = unsafe { value.as_ref() } {
        let identity = Rc::as_ptr(fields) as usize;
        if PROTOTYPES.with(|table| table.borrow().get(&identity).is_some_and(|v| v.is_null())) {
            return 0;
        }
    }
    unsafe { thaw_json_is_object_like(value) }
}

#[no_mangle]
/// # Safety
/// `value` must be null or point to a valid JSON `Value`.
pub unsafe extern "C" fn thaw_json_is_object_like(value: *const Value) -> u8 {
    match unsafe { value.as_ref() } {
        Some(Value::Host(lease)) => u8::from(host_query(lease, 9).as_deref() == Some("1")),
        Some(Value::Array(_)) => 1,
        Some(value @ Value::Object(_)) => {
            u8::from(!is_napi_undefined(value) && non_finite_number(value).is_none())
        }
        _ => 0,
    }
}

fn alloc_pointer_array(values: Vec<*mut u8>) -> *mut u8 {
    let output = thaw_arena::thaw_arena_alloc(8 + values.len() * 8, 8);
    if output.is_null() {
        return output;
    }
    unsafe { (output as *mut i64).write(values.len() as i64) };
    for (index, value) in values.into_iter().enumerate() {
        unsafe { (output.add(8 + index * 8) as *mut *mut u8).write(value) };
    }
    output
}

fn enumerable_entries(value: &Value) -> Vec<(Vec<u8>, Value)> {
    match value {
        Value::Host(lease) => host_enumerable_entries(lease),
        Value::Object(fields) => ordered_object_fields_shared(fields)
            .into_iter()
            .filter(|(key, _)| !is_private_slot_key(key))
            .map(|(key, value)| (key.clone(), value.clone()))
            .collect(),
        Value::Array(items) => shared_array_ref(items)
            .iter()
            .enumerate()
            .filter(|(index, _)| array_has_index(items, *index))
            .map(|(index, value)| (index.to_string().into_bytes(), (**value).clone()))
            .collect(),
        // A framed Error's own enumerable props live in its `\u{5}` bag, not in its characters.
        Value::String(text) if error_ref(value).is_some() => {
            let json = unsafe { thaw_error_entries_json(error_ref(value).unwrap()) };
            let live = JsonParser::new(unsafe { CStr::from_ptr(json) }.to_bytes()).parse();
            live.as_ref()
                .and_then(|v| v.as_object())
                .map(|object| {
                    object
                        .iter()
                        .map(|(key, value)| (key.clone(), (**value).clone()))
                        .collect()
                })
                .unwrap_or_default()
        }
        Value::String(text)
            if is_error_frame_text(text.as_bytes())
                && thaw_arena::error_wire::parse_tagged(text.as_bytes()).is_some() =>
        {
            let mut fields = Fields::new();
            if let Some(frame) = thaw_arena::error_wire::parse_tagged(text.as_bytes()) {
                add_error_suffix_properties(&mut fields, frame.suffix, true);
                // A constructor `cause` is a hidden own property.
                if frame_bag_has(frame.suffix, b"\x02cause")
                    || (frame.suffix.contains(&2) && !frame_bag_has(frame.suffix, b"cause"))
                {
                    fields.shift_remove(b"cause".as_slice());
                }
            }
            fields.shift_remove(b"stack".as_slice());
            fields.shift_remove(b"message".as_slice());
            fields
                .into_iter()
                .map(|(key, value)| (key, value.into_value()))
                .collect()
        }
        Value::String(text) => text
            .encode_utf16()
            .enumerate()
            .map(|(index, unit)| (index.to_string().into_bytes(), utf16_unit_value(unit)))
            .collect(),
        Value::Wtf8(bytes) => wtf8_decode_utf16(bytes)
            .into_iter()
            .enumerate()
            .map(|(index, unit)| (index.to_string().into_bytes(), utf16_unit_value(unit)))
            .collect(),
        _ => Vec::new(),
    }
}

/// `Object.keys`/`values`/`entries`/`for...in` see string keys only; symbol keys
/// are stored as sentinel-texted keys that `is_symbol_key_wire` recognises.
fn enumerable_string_entries(value: &Value) -> Vec<(Vec<u8>, Value)> {
    let mut entries = enumerable_entries(value);
    entries.retain(|(key, _)| !is_symbol_key_wire(key));
    entries
}

/// Whether a stored property key is a Symbol's wire text rather than a string:
/// the `\u{1f}@@name` well-known sentinel, a unique `\u{3}<id>[:description]`
/// or a registered `\u{3}R<id>:key` symbol (see `thaw_symbol_new`/`thaw_symbol_for`).
fn is_symbol_key_wire(key: &[u8]) -> bool {
    if key.starts_with(b"\x1f@@") {
        return true;
    }
    let Some(rest) = key.strip_prefix(b"\x03") else {
        return false;
    };
    let rest = rest.strip_prefix(b"R").unwrap_or(rest);
    let digits = rest.iter().take_while(|byte| byte.is_ascii_digit()).count();
    digits > 0 && matches!(rest.get(digits), None | Some(b':'))
}

/// The native wire text of a live thaw-js Symbol that has one: `\x1f@@name` for a well-known symbol, the AOT
/// registry's `\x03R<id>:key` for a `Symbol.for` one (so it equals what native code holds for the same key).
/// A unique symbol answers its `\u{3}<id>[:description]` text, made from its id by the host.
fn host_symbol_wire(lease: &HostLease) -> Option<Vec<u8>> {
    if host_query(lease, 0)?.as_str() != "symbol" {
        return None;
    }
    let kind = host_query(lease, 61)?;
    if let Some(name) = kind.strip_prefix('W') {
        return Some(format!("\u{1f}@@{name}").into_bytes());
    }
    if let Some(text) = kind.strip_prefix('U') {
        return Some(text.as_bytes().to_vec());
    }
    let key = std::ffi::CString::new(kind.strip_prefix('R')?).ok()?;
    let text = unsafe { thaw_symbol_for(key.as_ptr()) };
    (!text.is_null()).then(|| unsafe { CStr::from_ptr(text) }.to_bytes().to_vec())
}

/// A Symbol's native wire text from a Json value: the text itself, or the text of a live thaw-js Symbol.
fn json_symbol_wire(value: &Value) -> Option<Vec<u8>> {
    match value {
        Value::String(text) if is_symbol_key_wire(text.as_bytes()) => {
            Some(text.as_bytes().to_vec())
        }
        Value::Wtf8(bytes) if is_symbol_key_wire(bytes) => Some(bytes.clone()),
        Value::Host(lease) => host_symbol_wire(lease),
        _ => None,
    }
}

/// `Symbol.prototype.description` of a Symbol's wire text: `Symbol.<name>` for a well-known one, the text after the
/// first `:` otherwise, `None` for a symbol made without a description.
fn symbol_description(key: &[u8]) -> Option<Vec<u8>> {
    if let Some(name) = key.strip_prefix(b"\x1f@@") {
        return Some([b"Symbol.".as_slice(), name].concat());
    }
    let colon = key.iter().position(|&byte| byte == b':')?;
    Some(key[colon + 1..].to_vec())
}

fn utf16_unit_value(unit: u16) -> Value {
    let bytes = wtf8_encode_utf16(&[unit]);
    match String::from_utf8(bytes) {
        Ok(text) => Value::String(text.into()),
        Err(error) => Value::Wtf8(error.into_bytes()),
    }
}

/// Wraps a freshly built native `[length][elem...]` array/tuple `buffer`
/// (a `[string, T]` entry pair, here) in a one-word "handle" cell, matching
/// thaw-llvm's `compile_array_wrap` -- every `Array`/`Tuple` value is a
/// handle now, including one built entirely in Rust like an
/// `Object.entries` pair, since it becomes an *element* of the outer
/// entries array and gets indexed back out expecting a handle. Returns
/// null if `buffer` is null (propagating an earlier allocation failure)
/// or if the handle's own allocation fails.
fn wrap_array_handle(buffer: *mut u8) -> *mut u8 {
    if buffer.is_null() {
        return std::ptr::null_mut();
    }
    let handle = thaw_arena::thaw_arena_alloc(16, 8);
    if handle.is_null() {
        return std::ptr::null_mut();
    }
    unsafe {
        (handle as *mut *mut u8).write(buffer);
        (handle.add(8) as *mut *mut u8).write(std::ptr::null_mut());
    }
    handle
}

/// Loads the current raw buffer pointer out of an array/tuple handle. See
/// `wrap_array_handle`. Returns null if `handle` itself is null.
///
/// # Safety
/// `handle` must be null or a pointer written by `wrap_array_handle` (or
/// thaw-llvm's `compile_array_wrap`).
unsafe fn unwrap_array_handle(handle: *const u8) -> *const u8 {
    if handle.is_null() {
        return std::ptr::null();
    }
    unsafe { (handle as *const *const u8).read() }
}

unsafe fn unwrap_array_presence(handle: *const u8) -> *const u8 {
    if handle.is_null() {
        return std::ptr::null();
    }
    unsafe { (handle.add(8) as *const *const u8).read() }
}

#[no_mangle]
/// # Safety
///
/// `value` must be null or point to a valid JSON `Value`.
pub unsafe extern "C" fn thaw_json_keys(value: *const Value) -> *mut u8 {
    if let Some(Value::Host(lease)) = unsafe { value.as_ref() } {
        return alloc_pointer_array(
            host_enumerate_values(lease, 2)
                .iter()
                .map(|key| native_string_value(key).cast())
                .collect(),
        );
    }
    let keys = unsafe { value.as_ref() }
        .map(enumerable_string_entries)
        .unwrap_or_default()
        .into_iter()
        .map(|(key, _)| key)
        .collect::<Vec<_>>();
    alloc_pointer_array(
        keys.into_iter()
            .map(|key| thaw_arena::owned_string(key).cast())
            .collect(),
    )
}

/// `for...in` key list: the object's own enumerable string keys, then each
/// enumerable key of the prototypes recorded by `Object.create` /
/// `Object.setPrototypeOf` that no earlier link already named.
///
/// # Safety
/// `value` must be null or point to a valid JSON `Value`.
#[no_mangle]
pub unsafe extern "C" fn thaw_json_for_in_keys(value: *const Value) -> *mut u8 {
    if let Some(Value::Host(lease)) = unsafe { value.as_ref() } {
        return alloc_pointer_array(
            host_enumerate_values(lease, 9)
                .iter()
                .map(|key| native_string_value(key).cast())
                .collect(),
        );
    }
    let mut keys: Vec<Vec<u8>> = Vec::new();
    let mut seen_keys = HashSet::new();
    let mut seen_links = HashSet::new();
    let mut current = unsafe { value.as_ref() }.cloned();
    while let Some(link) = current {
        for (key, _) in enumerable_string_entries(&link) {
            if seen_keys.insert(key.clone()) {
                keys.push(key);
            }
        }
        let Some(identity) = object_identity_key(&link) else {
            break;
        };
        if !seen_links.insert(identity) {
            break;
        }
        current = PROTOTYPES
            .with(|table| table.borrow().get(&identity).cloned())
            .filter(|prototype| !matches!(prototype, Value::Null));
    }
    alloc_pointer_array(
        keys.into_iter()
            .map(|key| thaw_arena::owned_string(key).cast())
            .collect(),
    )
}

#[no_mangle]
/// # Safety
/// `value` must be null or point to a valid JSON `Value`.
pub unsafe extern "C" fn thaw_json_own_keys(value: *const Value) -> *mut u8 {
    if let Some(Value::Host(lease)) = unsafe { value.as_ref() } {
        return alloc_pointer_array(
            host_enumerate_values(lease, 1)
                .into_iter()
                .map(|key| {
                    Rc::into_raw(Rc::<Value>::new(key.into_value()))
                        .cast_mut()
                        .cast()
                })
                .collect(),
        );
    }
    let keys: Vec<Slot> = match unsafe { value.as_ref() } {
        Some(Value::Array(items)) => (0..shared_array_ref(items).len())
            .filter(|index| array_has_index(items, *index))
            .map(|index| Value::String(index.to_string().into()))
            .chain(std::iter::once(Value::String(
                ("length".to_string()).into(),
            )))
            .collect(),
        Some(value) => {
            // Strings first, then Symbols (each in insertion order), like `Reflect.ownKeys`.
            let (symbols, strings): (Vec<_>, Vec<_>) = enumerable_entries(value)
                .into_iter()
                .map(|(key, _)| key)
                .partition(|key| is_symbol_key_wire(key));
            strings
                .into_iter()
                .chain(symbols)
                .map(Value::Wtf8)
                .collect()
        }
        None => Vec::new(),
    };
    alloc_pointer_array(
        keys.into_iter()
            .map(|key| {
                Rc::into_raw(Rc::<Value>::new(key.into_value()))
                    .cast_mut()
                    .cast()
            })
            .collect(),
    )
}

/// `Object.getOwnPropertySymbols`: the Symbol keys (their wire text) of a `Json` object.
///
/// # Safety
/// `value` must be null or point to a valid JSON `Value`.
#[no_mangle]
pub unsafe extern "C" fn thaw_json_own_symbols(value: *const Value) -> *mut u8 {
    if let Some(Value::Host(lease)) = unsafe { value.as_ref() } {
        // A live object: its own keys (mode 1) list Symbols as their wire text.
        let mut symbols: Vec<Slot> = Vec::new();
        let mut texts: Vec<Vec<u8>> = Vec::new();
        for key in host_enumerate_values(lease, 1) {
            let (text, key) = match key.into_value() {
                Value::String(text) if is_symbol_key_wire(text.as_bytes()) => {
                    (text.as_bytes().to_vec(), Value::String(text))
                }
                Value::Wtf8(bytes) if is_symbol_key_wire(&bytes) => {
                    (bytes.clone(), Value::Wtf8(bytes))
                }
                // a live symbol key (one thaw-js holds) reads as its wire text
                Value::Host(lease) => match host_symbol_wire(&lease) {
                    Some(bytes) => (bytes.clone(), Value::Wtf8(bytes)),
                    None => continue,
                },
                _ => continue,
            };
            // a string key spelled like the symbol's text is the same listing, not a second symbol
            if !texts.contains(&text) {
                texts.push(text);
                symbols.push((key).into());
            }
        }
        return alloc_pointer_array(
            symbols
                .into_iter()
                .map(|key| {
                    Rc::into_raw(Rc::<Value>::new(key.into_value()))
                        .cast_mut()
                        .cast()
                })
                .collect(),
        );
    }
    let symbols = match unsafe { value.as_ref() } {
        Some(value @ Value::Object(_)) => enumerable_entries(value)
            .into_iter()
            .map(|(key, _)| key)
            .filter(|key| is_symbol_key_wire(key))
            .collect(),
        _ => Vec::new(),
    };
    alloc_pointer_array(
        symbols
            .into_iter()
            .map(|key| Rc::into_raw(Rc::new(Value::Wtf8(key))).cast_mut().cast())
            .collect(),
    )
}

#[no_mangle]
/// # Safety
///
/// `value` must be null or point to a valid JSON `Value`.
pub unsafe extern "C" fn thaw_json_values(value: *const Value) -> *mut u8 {
    if let Some(Value::Host(lease)) = unsafe { value.as_ref() } {
        return alloc_pointer_array(
            host_enumerate_values(lease, 3)
                .into_iter()
                .map(|value| {
                    Rc::into_raw(Rc::<Value>::new(value.into_value()))
                        .cast_mut()
                        .cast()
                })
                .collect(),
        );
    }
    let values = unsafe { value.as_ref() }
        .map(enumerable_string_entries)
        .unwrap_or_default()
        .into_iter()
        .map(|(_, value)| value)
        .collect::<Vec<_>>();
    alloc_pointer_array(
        values
            .into_iter()
            .map(|value: Value| Rc::into_raw(Rc::<Value>::new(value)).cast_mut().cast())
            .collect(),
    )
}

fn object_values(value: *const Value) -> Vec<Slot> {
    match unsafe { value.as_ref() } {
        Some(Value::Host(lease)) => host_enumerate_values(lease, 3),
        Some(Value::Object(fields)) => ordered_object_fields_shared(fields)
            .into_iter()
            .map(|(_, value)| value.clone())
            .collect(),
        _ => Vec::new(),
    }
}

fn alloc_scalar_array(
    values: &[Slot],
    element_bytes: usize,
    write: impl Fn(*mut u8, &Value),
) -> *mut u8 {
    let output =
        thaw_arena::thaw_arena_alloc(8 + values.len() * element_bytes, element_bytes.min(8));
    if output.is_null() {
        return output;
    }
    unsafe { (output as *mut i64).write(values.len() as i64) };
    for (index, value) in values.iter().enumerate() {
        write(unsafe { output.add(8 + index * element_bytes) }, value);
    }
    output
}

#[no_mangle]
/// # Safety
///
/// `value` must be null or point to a valid JSON object containing numbers.
pub unsafe extern "C" fn thaw_json_number_values(value: *const Value) -> *mut u8 {
    alloc_scalar_array(&object_values(value), 8, |slot, value| unsafe {
        (slot as *mut f64).write(if matches!(value, Value::Host(_) | Value::BigInt(_)) {
            json_to_number(value)
        } else {
            non_finite_number(value)
                .or_else(|| value.as_f64())
                .unwrap_or(0.0)
        });
    })
}

fn native_string_value(value: &Value) -> *mut c_char {
    match value {
        Value::String(text) => thaw_arena::owned_string(text.as_str()),
        Value::Wtf8(bytes) => thaw_arena::owned_string(bytes),
        Value::BigInt(decimal) => thaw_arena::owned_string(decimal),
        Value::Host(_) => thaw_json_as_string(value as *const Value as *mut Value).cast_mut(),
        _ => thaw_arena::owned_string(b""),
    }
}

#[no_mangle]
/// # Safety
///
/// `value` must be null or point to a valid JSON object containing strings.
pub unsafe extern "C" fn thaw_json_string_values(value: *const Value) -> *mut u8 {
    alloc_scalar_array(&object_values(value), 8, |slot, value| unsafe {
        (slot as *mut *mut u8).write(native_string_value(value).cast());
    })
}

#[no_mangle]
/// # Safety
///
/// `value` must be null or point to a valid JSON object containing booleans.
pub unsafe extern "C" fn thaw_json_bool_values(value: *const Value) -> *mut u8 {
    alloc_scalar_array(&object_values(value), 1, |slot, value| unsafe {
        slot.write(if matches!(value, Value::Host(_) | Value::BigInt(_)) {
            thaw_json_as_bool(value as *const Value as *mut Value)
        } else {
            value.as_bool().unwrap_or(false).into()
        });
    })
}

#[no_mangle]
/// # Safety
///
/// `value` must be null or point to a valid JSON `Value`.
pub unsafe extern "C" fn thaw_json_entries(value: *const Value) -> *mut u8 {
    let entries = unsafe { value.as_ref() }
        .map(enumerable_string_entries)
        .unwrap_or_default();
    alloc_pointer_array(
        entries
            .into_iter()
            .map(|(key, value)| {
                wrap_array_handle(alloc_pointer_array(vec![
                    thaw_arena::owned_string(key).cast(),
                    Rc::into_raw(Rc::<Value>::new(value)).cast_mut().cast(),
                ]))
            })
            .collect(),
    )
}

fn alloc_typed_entries(value: *const Value, write: impl Fn(*mut u8, &Value)) -> *mut u8 {
    let entries = match unsafe { value.as_ref() } {
        Some(Value::Object(fields)) => ordered_object_fields_shared(fields),
        _ => Vec::new(),
    };
    alloc_pointer_array(
        entries
            .into_iter()
            .map(|(key, value)| {
                let entry = thaw_arena::thaw_arena_alloc(24, 8);
                if entry.is_null() {
                    return entry;
                }
                unsafe {
                    (entry as *mut i64).write(2);
                    (entry.add(8) as *mut *mut u8).write(thaw_arena::owned_string(key).cast());
                }
                write(unsafe { entry.add(16) }, value);
                wrap_array_handle(entry)
            })
            .collect(),
    )
}

#[no_mangle]
/// # Safety
///
/// `value` must be null or point to a valid JSON object containing numbers.
pub unsafe extern "C" fn thaw_json_number_entries(value: *const Value) -> *mut u8 {
    alloc_typed_entries(value, |slot, value| unsafe {
        (slot as *mut f64).write(
            non_finite_number(value)
                .or_else(|| value.as_f64())
                .unwrap_or(0.0),
        );
    })
}

#[no_mangle]
/// # Safety
///
/// `value` must be null or point to a valid JSON object containing strings.
pub unsafe extern "C" fn thaw_json_string_entries(value: *const Value) -> *mut u8 {
    alloc_typed_entries(value, |slot, value| unsafe {
        (slot as *mut *mut u8).write(native_string_value(value).cast());
    })
}

#[no_mangle]
/// # Safety
///
/// `value` must be null or point to a valid JSON object containing booleans.
pub unsafe extern "C" fn thaw_json_bool_entries(value: *const Value) -> *mut u8 {
    alloc_typed_entries(value, |slot, value| unsafe {
        slot.write(value.as_bool().unwrap_or(false).into());
    })
}

fn object_from_typed_entries(
    entries: *const u8,
    presence: *const u8,
    read: impl Fn(*const u8) -> Value,
) -> *mut Value {
    FROM_ENTRIES_ERROR.with(|error| error.set(false));
    let mut object = Fields::new();
    if entries.is_null() {
        return leak(Value::shared_object(object));
    }
    let length = unsafe { (entries as *const i64).read() }.max(0) as usize;
    for index in 0..length {
        if !presence.is_null() {
            let mask_len = unsafe { (presence as *const u64).read() as usize };
            if index < mask_len && unsafe { presence.add(8 + index).read() } == 0 {
                FROM_ENTRIES_ERROR.with(|error| error.set(true));
                break;
            }
        }
        let handle = unsafe { (entries.add(8 + index * 8) as *const *const u8).read() };
        let entry = unsafe { unwrap_array_handle(handle) };
        if entry.is_null() {
            FROM_ENTRIES_ERROR.with(|error| error.set(true));
            break;
        }
        if unsafe { (entry as *const i64).read() } < 2 {
            FROM_ENTRIES_ERROR.with(|error| error.set(true));
            break;
        }
        let key = unsafe { (entry.add(8) as *const *const c_char).read() };
        if key.is_null() {
            FROM_ENTRIES_ERROR.with(|error| error.set(true));
            break;
        }
        object.insert(to_key(key), (read(unsafe { entry.add(16) })).into());
    }
    leak(Value::shared_object(object))
}

#[no_mangle]
/// # Safety
///
/// `entries` must be null or point to a native `[string, number][]` array.
pub unsafe extern "C" fn thaw_json_object_from_number_entries(
    entries: *const u8,
    presence: *const u8,
) -> *mut Value {
    object_from_typed_entries(entries, presence, |slot| {
        let value = unsafe { (slot as *const f64).read() };
        number_value(value)
    })
}

#[no_mangle]
/// # Safety
///
/// `entries` must be null or point to a native `[string, string][]` array.
pub unsafe extern "C" fn thaw_json_object_from_string_entries(
    entries: *const u8,
    presence: *const u8,
) -> *mut Value {
    object_from_typed_entries(entries, presence, |slot| {
        let value = unsafe { (slot as *const *const c_char).read() };
        string_value(value)
    })
}

#[no_mangle]
/// # Safety
///
/// `entries` must be null or point to a native `[string, boolean][]` array.
pub unsafe extern "C" fn thaw_json_object_from_bool_entries(
    entries: *const u8,
    presence: *const u8,
) -> *mut Value {
    object_from_typed_entries(entries, presence, |slot| {
        Value::Bool(unsafe { slot.read() } != 0)
    })
}

#[no_mangle]
/// # Safety
///
/// `entries` must be null or point to a native `[string, Json][]` array.
pub unsafe extern "C" fn thaw_json_object_from_json_entries(
    entries: *const u8,
    presence: *const u8,
) -> *mut Value {
    object_from_typed_entries(entries, presence, |slot| {
        let value = unsafe { (slot as *const *const Value).read() };
        unsafe { value.as_ref() }.cloned().unwrap_or(Value::Null)
    })
}

#[no_mangle]
/// # Safety
///
/// `value` must be null or point to a valid JSON `Value`; `key` must point to
/// a valid NUL-terminated string.
pub unsafe extern "C" fn thaw_json_has_own(value: *const Value, key: *const c_char) -> u8 {
    let key = to_key(key);
    match unsafe { value.as_ref() } {
        Some(Value::Host(lease)) => u8::from(host_property_predicate(lease, &key, 1)),
        Some(value) if error_ref(value).is_some() => {
            u8::from(error_has_prop(error_ref(value).unwrap(), &key))
        }
        Some(value) => json_has_own_value(value, &key).into(),
        None => 0,
    }
}

#[no_mangle]
/// # Safety
///
/// `value` must be null or point to a valid JSON `Value`; `key` must point to
/// a valid NUL-terminated string.
pub unsafe extern "C" fn thaw_json_property_is_enumerable(
    value: *const Value,
    key: *const c_char,
) -> u8 {
    let key = to_key(key);
    match unsafe { value.as_ref() } {
        Some(Value::Host(lease)) => u8::from(host_property_predicate(lease, &key, 3)),
        Some(Value::Array(_)) if key == b"length" => 0,
        Some(Value::String(text)) => u8::from(
            array_index_key(&key)
                .is_some_and(|index| (index as usize) < text.encode_utf16().count()),
        ),
        Some(Value::Wtf8(bytes)) => u8::from(
            array_index_key(&key).is_some_and(|index| (index as usize) < utf16_length(bytes)),
        ),
        Some(value) => json_has_own_value(value, &key).into(),
        None => 0,
    }
}

fn json_number_is(left: f64, right: f64) -> bool {
    (left.is_nan() && right.is_nan()) || (left == right && left.to_bits() == right.to_bits())
}

fn string_bytes(value: &Value) -> Option<&[u8]> {
    match value {
        Value::String(text) => Some(text.as_bytes()),
        Value::Wtf8(bytes) => Some(bytes.as_slice()),
        _ => None,
    }
}

fn same_string(left: &Value, right: &Value) -> Option<bool> {
    Some(json_strings_same(string_bytes(left)?, string_bytes(right)?))
}

/// The live handle a value stands for: a host lease, or the one-key `{"__thaw_tjs_handle__": id}` marker
/// thaw-js hands back for a live object. Two values with the same id are the same object (the host gives
/// one live object one id). Id 0 (`undefined`) is not a handle here, so the callers' undefined checks keep it.
fn json_handle_ref(value: &Value) -> Option<u64> {
    match value {
        Value::Host(lease) => Some(lease.handle).filter(|&id| id != 0),
        _ => value
            .as_object()
            .filter(|fields| fields.len() == 1)
            .and_then(|fields| fields.get(b"__thaw_tjs_handle__".as_slice()))
            .and_then(|v| v.as_f64())
            .filter(|id| id.is_finite() && *id >= 1.0 && id.fract() == 0.0)
            .map(|id| id as u64),
    }
}

/// Identity of two handle-backed values (see `json_handle_ref`): equal ids are the same object. A marker
/// is thaw-js's canonical id, so a marker with another id is a different object; two leases with different
/// ids fall back to the host's own identity (`None`), as other engines' leases may name one object twice.
fn same_json_handle(left: &Value, right: &Value) -> Option<bool> {
    let (left_id, right_id) = (json_handle_ref(left)?, json_handle_ref(right)?);
    if left_id == right_id {
        return Some(true);
    }
    let marker = matches!(left, Value::Object(_)) || matches!(right, Value::Object(_));
    marker.then_some(false)
}

#[no_mangle]
/// # Safety
///
/// Both operands must be null or point to valid JSON `Value`s.
pub unsafe extern "C" fn thaw_json_object_is(left: *const Value, right: *const Value) -> u8 {
    if let (Some(left), Some(right)) = (unsafe { left.as_ref() }, unsafe { right.as_ref() }) {
        if is_napi_undefined(left) || is_napi_undefined(right) {
            return u8::from(is_napi_undefined(left) && is_napi_undefined(right));
        }
        let left_number = non_finite_number(left);
        let right_number = non_finite_number(right);
        if left_number.is_some() || right_number.is_some() {
            return u8::from(
                left_number
                    .zip(right_number)
                    .is_some_and(|(left, right)| json_number_is(left, right)),
            );
        }
        if let Some(same) = same_json_handle(left, right) {
            return u8::from(same);
        }
    }
    let result = match (unsafe { left.as_ref() }, unsafe { right.as_ref() }) {
        (Some(Value::Null), Some(Value::Null)) => true,
        (Some(Value::Bool(left)), Some(Value::Bool(right))) => left == right,
        (Some(Value::String(left)), Some(Value::String(right))) => left == right,
        (Some(Value::Wtf8(_)), Some(Value::Wtf8(_)))
        | (Some(Value::String(_)), Some(Value::Wtf8(_)))
        | (Some(Value::Wtf8(_)), Some(Value::String(_))) => {
            same_string(unsafe { &*left }, unsafe { &*right }).unwrap_or(false)
        }
        (Some(Value::BigInt(left)), Some(Value::BigInt(right))) => left == right,
        (Some(Value::Number(left)), Some(Value::Number(right))) => left
            .as_f64()
            .zip(right.as_f64())
            .is_some_and(|(left, right)| json_number_is(left, right)),
        (Some(Value::Array(left)), Some(Value::Array(right))) => Rc::ptr_eq(left, right),
        (Some(Value::Object(left)), Some(Value::Object(right))) => Rc::ptr_eq(left, right),
        (Some(Value::Host(left)), Some(Value::Host(right))) => left.handle == right.handle,
        _ => false,
    };
    result.into()
}

/// `===` between two dynamic (`Json`-typed) values -- real ECMAScript
/// Strict Equality Comparison: `undefined`/`null` compare by their own
/// kind, a number/string/boolean by value (a real `NaN` is unequal to
/// itself, matching spec, since it's excluded before the `Number` arm
/// below), and an array/object by real reference identity (`Rc::ptr_eq`
/// on the shared container `Value`'s own doc comment describes) --
/// *not* by structurally comparing their fields, so two separately-
/// allocated `Json` values that happen to hold identical array/object
/// content stay unequal, matching real `{} === {}` being `false`.
/// Exported from here (not thaw-runtime, `.indexOf()`/`.includes()`'s own
/// crate) because only this crate's `Value` has real access to the
/// shared container's identity -- thaw-runtime has no Cargo dependency
/// on this crate (each of thaw-arena/thaw-runtime/thaw-std is built as
/// its own independent static archive and only combined at the final
/// system-link step, so a real Rust-level dependency between them would
/// duplicate every `#[no_mangle]` symbol they share), and calls this the
/// same "resolved at link time" way `thaw_string_to_number`/
/// `thaw_date_to_iso_string` already are.
///
/// # Safety
/// `a` and `b` must each be null or point to a valid JSON `Value`.
#[no_mangle]
pub unsafe extern "C" fn thaw_json_strict_equal(a: *const Value, b: *const Value) -> u8 {
    let (Some(a_val), Some(b_val)) = (unsafe { a.as_ref() }, unsafe { b.as_ref() }) else {
        return u8::from(std::ptr::eq(a, b));
    };
    let a_undefined = is_napi_undefined(a_val);
    let b_undefined = is_napi_undefined(b_val);
    if a_undefined || b_undefined {
        return u8::from(a_undefined && b_undefined);
    }
    let a_non_finite = non_finite_number(a_val);
    let b_non_finite = non_finite_number(b_val);
    if a_non_finite.is_some() || b_non_finite.is_some() {
        return u8::from(a_non_finite.is_some() && a_non_finite == b_non_finite);
    }
    if let Some(same) = same_json_handle(a_val, b_val) {
        return u8::from(same);
    }
    u8::from(match (a_val, b_val) {
        (Value::Null, Value::Null) => true,
        (Value::Bool(x), Value::Bool(y)) => x == y,
        (Value::BigInt(x), Value::BigInt(y)) => x == y,
        (Value::Number(x), Value::Number(y)) => x.as_f64() == y.as_f64(),
        (Value::String(x), Value::String(y)) => json_strings_same(x.as_bytes(), y.as_bytes()),
        (Value::Wtf8(_), Value::Wtf8(_))
        | (Value::String(_), Value::Wtf8(_))
        | (Value::Wtf8(_), Value::String(_)) => same_string(a_val, b_val).unwrap_or(false),
        (Value::Array(x), Value::Array(y)) => Rc::ptr_eq(x, y),
        (Value::Object(x), Value::Object(y)) => Rc::ptr_eq(x, y),
        (Value::Host(x), Value::Host(y)) => {
            x.handle == y.handle
                || {
                    // Two handles of one registered/well-known Symbol are one symbol.
                    matches!((host_symbol_wire(x), host_symbol_wire(y)), (Some(left), Some(right)) if left == right)
                }
        }
        // A live thaw-js Symbol equals the native wire text of the same registered/well-known symbol.
        (Value::Host(_), Value::String(_) | Value::Wtf8(_))
        | (Value::String(_) | Value::Wtf8(_), Value::Host(_)) => {
            matches!((json_symbol_wire(a_val), json_symbol_wire(b_val)), (Some(left), Some(right)) if left == right)
        }
        (Value::Bytes(x), Value::Bytes(y)) => x.record == y.record,
        _ => false,
    })
}

/// `SameValueZero` between two dynamic (`Json`-typed) values -- used for
/// `Map<any, V>`/`Set<any>` key equality (thaw-runtime's `maps.rs`'s
/// `AnyKey`), unlike `thaw_json_strict_equal` (`===`): the one real
/// difference is `NaN`, which `SameValueZero` treats as equal to itself.
///
/// # Safety
/// `a` and `b` must each be null or point to a valid JSON `Value`.
#[no_mangle]
pub unsafe extern "C" fn thaw_json_same_value_zero(a: *const Value, b: *const Value) -> u8 {
    let (Some(a_val), Some(b_val)) = (unsafe { a.as_ref() }, unsafe { b.as_ref() }) else {
        return u8::from(std::ptr::eq(a, b));
    };
    let a_undefined = is_napi_undefined(a_val);
    let b_undefined = is_napi_undefined(b_val);
    if a_undefined || b_undefined {
        return u8::from(a_undefined && b_undefined);
    }
    let a_non_finite = non_finite_number(a_val);
    let b_non_finite = non_finite_number(b_val);
    if a_non_finite.is_some() || b_non_finite.is_some() {
        return u8::from(match (a_non_finite, b_non_finite) {
            (Some(x), Some(y)) if x.is_nan() && y.is_nan() => true,
            (Some(x), Some(y)) => x == y,
            _ => false,
        });
    }
    if let Some(same) = same_json_handle(a_val, b_val) {
        return u8::from(same);
    }
    u8::from(match (a_val, b_val) {
        (Value::Null, Value::Null) => true,
        (Value::Bool(x), Value::Bool(y)) => x == y,
        (Value::BigInt(x), Value::BigInt(y)) => x == y,
        (Value::Number(x), Value::Number(y)) => x.as_f64() == y.as_f64(),
        (Value::String(x), Value::String(y)) => json_strings_same(x.as_bytes(), y.as_bytes()),
        (Value::Wtf8(_), Value::Wtf8(_))
        | (Value::String(_), Value::Wtf8(_))
        | (Value::Wtf8(_), Value::String(_)) => same_string(a_val, b_val).unwrap_or(false),
        (
            Value::Array(_) | Value::Object(_) | Value::Host(_),
            Value::Array(_) | Value::Object(_) | Value::Host(_),
        ) => collection_key_identity(a_val) == collection_key_identity(b_val),
        _ => false,
    })
}

/// The stable identity shared by a native container and its JS shadow,
/// with reference identity for other objects and `0` for scalars. Used by
/// thaw-runtime's `AnyKey` (`maps.rs`) as the hash for a `Map<any, V>`/
/// `Set<any>` key that's itself an Array/Object -- it has to track
/// `thaw_json_same_value_zero`'s own real-reference-identity notion, not
/// the raw outer pointer (a fresh `leak`ed wrapper on every read, see
/// `Value`'s own doc comment), or two aliases of the same shared value
/// would hash unequally despite comparing equal, breaking that hash
/// table's own equal-keys-hash-equally invariant.
///
/// # Safety
/// `value` must be null or point to a valid JSON `Value`.
#[no_mangle]
pub unsafe extern "C" fn thaw_json_identity_key(value: *const Value) -> u64 {
    unsafe { value.as_ref() }
        .map(collection_key_identity)
        .unwrap_or(0)
}

fn collection_key_identity(value: &Value) -> u64 {
    // A marker compares by its thaw-js id (`same_json_handle`), so it shares the scalar bucket that
    // a host lease with that id hashes to under thaw-js (`host_query` 25 answers "0" there).
    if matches!(value, Value::Object(_)) && json_handle_ref(value).is_some() {
        return 0;
    }
    let serial = match value {
        Value::Host(lease) => host_query(lease, 25)
            .and_then(|serial| serial.parse::<u64>().ok())
            .unwrap_or(0),
        _ => graph_origin_serial(value),
    };
    if serial != 0 {
        // Assign before first insertion so projecting a key never changes its hash.
        serial << 1
    } else {
        object_identity_key(value)
            .map(|key| ((key as u64) << 1) | 1)
            .unwrap_or(0)
    }
}

#[no_mangle]
/// # Safety
///
/// `value` must be null or point to a valid JSON `Value`.
pub unsafe extern "C" fn thaw_json_object_is_number(value: *const Value, other: f64) -> u8 {
    unsafe { value.as_ref() }
        .and_then(|value| non_finite_number(value).or_else(|| value.as_f64()))
        .is_some_and(|value| json_number_is(value, other))
        .into()
}

#[no_mangle]
/// # Safety
///
/// `value` must be null or point to a valid JSON `Value`; `other` must point
/// to a valid NUL-terminated string.
pub unsafe extern "C" fn thaw_json_object_is_string(
    value: *const Value,
    other: *const c_char,
) -> u8 {
    unsafe { value.as_ref() }
        .and_then(string_bytes)
        .is_some_and(|value| value == unsafe { CStr::from_ptr(other) }.to_bytes())
        .into()
}

#[no_mangle]
/// # Safety
///
/// `value` must be null or point to a valid JSON `Value`.
pub unsafe extern "C" fn thaw_json_object_is_bool(value: *const Value, other: bool) -> u8 {
    unsafe { value.as_ref() }
        .and_then(|v| v.as_bool())
        .is_some_and(|value| value == other)
        .into()
}

#[no_mangle]
pub extern "C" fn thaw_json_array_push_number(array: *mut Value, value: f64) {
    if let Some(mut items) = (unsafe { array.as_ref() }).and_then(|v| v.as_array_mut()) {
        items.push((number_value(value)).into());
    }
}

#[no_mangle]
pub extern "C" fn thaw_json_array_push_string(array: *mut Value, value: *const c_char) {
    if let Some(mut items) = (unsafe { array.as_ref() }).and_then(|v| v.as_array_mut()) {
        // A null `Str` slot is an `undefined` element (a tagged template's invalid-escape cooked entry).
        items.push(if value.is_null() {
            (napi_undefined_value()).into()
        } else {
            (string_value(value)).into()
        });
    }
}

/// Pushes the complete registered native WTF-8 string, including embedded NUL bytes.
#[no_mangle]
pub extern "C" fn thaw_json_array_push_native_wtf8_string(array: *mut Value, value: *const c_char) {
    if let Some(mut items) = (unsafe { array.as_ref() }).and_then(|v| v.as_array_mut()) {
        items.push(if value.is_null() {
            (Value::Null).into()
        } else {
            let bytes = unsafe { thaw_arena::NativeStr::from_ptr(value) }
                .to_bytes()
                .to_vec();
            (utf8_or_wtf8(bytes)).into()
        });
    }
}

#[no_mangle]
pub extern "C" fn thaw_json_array_push_bool(array: *mut Value, value: u8) {
    if let Some(mut items) = (unsafe { array.as_ref() }).and_then(|v| v.as_array_mut()) {
        items.push((Value::Bool(value != 0)).into());
    }
}

/// The presence mask (`[i64 length][one byte per index: 1 present, 0 hole]`, arena-owned) of the array in
/// `value`, or null when it has no holes. A native array decoded from a Json array uses it to keep holes.
///
/// # Safety
/// `value` must be null or point to a valid JSON `Value`.
#[no_mangle]
pub unsafe extern "C" fn thaw_json_array_hole_mask(value: *const Value) -> *mut u8 {
    let (length, holes): (usize, Vec<usize>) = match unsafe { value.as_ref() } {
        Some(Value::Array(items)) => {
            let length = shared_array_ref(items).len();
            (
                (length),
                (0..length)
                    .filter(|i| !array_has_index(items, *i))
                    .collect(),
            )
        }
        Some(Value::Host(lease)) => {
            let Some(text) = host_query(lease, 33) else {
                return std::ptr::null_mut();
            };
            let holes: Vec<usize> = text
                .trim_matches(|c| c == '[' || c == ']')
                .split(',')
                .filter_map(|n| n.trim().parse().ok())
                .collect();
            (thaw_json_array_length(value as *mut Value) as usize, holes)
        }
        _ => return std::ptr::null_mut(),
    };
    if holes.is_empty() {
        return std::ptr::null_mut();
    }
    let mask = thaw_arena::thaw_arena_alloc(length + 8, 1);
    if mask.is_null() {
        return mask;
    }
    unsafe {
        mask.cast::<i64>().write_unaligned(length as i64);
        std::ptr::write_bytes(mask.add(8), 1, length);
        for hole in holes.into_iter().filter(|hole| *hole < length) {
            mask.add(8 + hole).write(0);
        }
    }
    mask
}

#[no_mangle]
pub extern "C" fn thaw_json_array_push_hole(array: *mut Value) {
    if let Some(Value::Array(items)) = unsafe { array.as_ref() } {
        let index = shared_array_ref(items).len();
        shared_array_ref_mut(items).push((napi_undefined_value()).into());
        mark_array_holes(items, std::iter::once(index));
    }
}

/// `array.shift()` on a plain Json array, in place: the removed first element (`undefined` for an empty array or a
/// hole); the remaining elements and their hole marks move down by one.
#[no_mangle]
pub extern "C" fn thaw_json_array_shift(array: *mut Value) -> *mut Value {
    let shifted = match unsafe { array.as_ref() } {
        Some(Value::Array(items)) if !shared_array_ref(items).is_empty() => {
            let hole = !array_has_index(items, 0);
            let element = shared_array_ref_mut(items).remove(0);
            ARRAY_HOLES.with(|holes| {
                if let Some(missing) = holes.borrow_mut().get_mut(&(Rc::as_ptr(items) as usize)) {
                    *missing = missing
                        .iter()
                        .filter(|index| **index != 0)
                        .map(|index| index - 1)
                        .collect();
                }
            });
            Some(if hole {
                napi_undefined_value()
            } else {
                element.into_value()
            })
        }
        _ => None,
    };
    track_typed_decode_child(leak(shifted.unwrap_or_else(napi_undefined_value)))
}

/// `array.pop()` on a plain Json array, in place: the removed last element (`undefined` for an empty array or a
/// hole, whose hole mark goes with it).
#[no_mangle]
pub extern "C" fn thaw_json_array_pop(array: *mut Value) -> *mut Value {
    let popped = match unsafe { array.as_ref() } {
        Some(Value::Array(items)) => shared_array_ref(items).len().checked_sub(1).map(|index| {
            let hole = !array_has_index(items, index);
            let element = shared_array_ref_mut(items).pop();
            if hole {
                ARRAY_HOLES.with(|holes| {
                    if let Some(missing) = holes.borrow_mut().get_mut(&(Rc::as_ptr(items) as usize))
                    {
                        missing.remove(&index);
                    }
                });
                return napi_undefined_value();
            }
            element
                .map(Slot::into_value)
                .unwrap_or_else(napi_undefined_value)
        }),
        _ => None,
    };
    track_typed_decode_child(leak(popped.unwrap_or_else(napi_undefined_value)))
}

/// `ToIntegerOrInfinity(relative)` counted from the end when negative, not clamped to the array.
fn relative_index(relative: f64, length: usize) -> f64 {
    let index = if relative.is_nan() {
        0.0
    } else {
        relative.trunc()
    };
    if index < 0.0 {
        index + length as f64
    } else {
        index
    }
}

/// `array.at(index)` of a plain array, without copying it.
#[no_mangle]
pub extern "C" fn thaw_json_array_at(array: *mut Value, index: f64) -> *mut Value {
    let found = match unsafe { array.as_ref() } {
        Some(Value::Array(items)) => {
            let at = relative_index(index, shared_array_ref(items).len());
            (at >= 0.0 && array_has_index(items, at as usize))
                .then(|| share_element(&shared_array_ref(items)[at as usize]))
        }
        _ => None,
    };
    track_typed_decode_child(found.unwrap_or_else(|| leak(napi_undefined_value())))
}

/// `array.slice(start, end)` of a plain array: copies only the range, holes staying holes.
#[no_mangle]
pub extern "C" fn thaw_json_array_slice_range(
    array: *mut Value,
    start: f64,
    end: f64,
) -> *mut Value {
    let Some(Value::Array(items)) = (unsafe { array.as_ref() }) else {
        return track_typed_decode_child(leak(Value::shared_array(Vec::new())));
    };
    let length = shared_array_ref(items).len();
    let bound = |relative| relative_index(relative, length).clamp(0.0, length as f64) as usize;
    let (start, end) = (bound(start), bound(end));
    let values = (start..end.max(start))
        // the value, not the slot: a slot's cell is copied on write, which would detach a shared object
        .map(|index| Slot::from(Value::clone(&shared_array_ref(items)[index])))
        .collect::<Vec<Slot>>();
    let holes = (start..end.max(start))
        .filter(|&index| !array_has_index(items, index))
        .map(|index| index - start)
        .collect::<Vec<_>>();
    let result = Value::shared_array(values);
    if let (Value::Array(copy), false) = (&result, holes.is_empty()) {
        mark_array_holes(copy, holes);
    }
    track_typed_decode_child(leak(result))
}

#[no_mangle]
pub extern "C" fn thaw_json_array_push_json(array: *mut Value, value: *mut Value) {
    let Some(value) = (unsafe { value.as_ref() }).cloned() else {
        return;
    };
    if let Some(mut items) = (unsafe { array.as_ref() }).and_then(|v| v.as_array_mut()) {
        items.push((value).into());
    }
}

#[no_mangle]
pub extern "C" fn thaw_json_receiver_bigint(value: i64) -> *mut Value {
    leak(Value::BigInt(value.to_string()))
}

/// A Json BigInt from its exact decimal digits (any size).
///
/// # Safety
/// `decimal` must be a valid NUL-terminated canonical decimal integer.
#[no_mangle]
pub unsafe extern "C" fn thaw_json_receiver_bigint_decimal(decimal: *const c_char) -> *mut Value {
    leak(Value::BigInt(
        unsafe { CStr::from_ptr(decimal) }
            .to_string_lossy()
            .into_owned(),
    ))
}

#[no_mangle]
pub extern "C" fn thaw_json_receiver_bool(value: u8) -> *mut Value {
    leak(Value::Bool(value != 0))
}

/// A number widened to `any`: an arena-owned box, as reading it back out of a temporary object gave.
#[no_mangle]
pub extern "C" fn thaw_json_box_number(value: f64) -> *mut Value {
    thaw_json_track_arena_owned_root(leak(number_value(value)))
}

#[no_mangle]
pub extern "C" fn thaw_json_receiver_number(value: f64) -> *mut Value {
    leak(number_value(value))
}

#[no_mangle]
pub extern "C" fn thaw_json_receiver_string(value: *const c_char) -> *mut Value {
    // A framed error string widened to `any` must keep its Error properties and identity.
    if !value.is_null() {
        let bytes = unsafe { CStr::from_ptr(value) }.to_bytes();
        // thaw-js: a framed-looking copy of a JS string stays a string, behind a token the engine decodes
        if engine_is_thaw_js()
            && PLAIN_FRAMED_STRINGS.with(|set| set.borrow().contains(&(value as usize)))
        {
            let mut fields = Fields::new();
            fields.insert(
                b"__thaw_tjs_str__".to_vec(),
                (utf8_or_wtf8(bytes.to_vec())).into(),
            );
            return leak(Value::shared_object(fields));
        }
        if is_error_frame_text(bytes) || bytes.starts_with(b"\x1eE1:") {
            if let Some(error) = error_value_from_text(value, bytes) {
                return leak(error);
            }
            if ERROR_FACTORY_OPERATIONS.with(|slot| slot.get().is_some())
                && HOST_ERROR.with(|slot| slot.borrow().is_some())
            {
                return std::ptr::null_mut();
            }
        }
    }
    leak(string_value(value))
}

/// The Error-shaped object for a framed error string, or `None` when `bytes` is
/// not one.
fn error_value_from_text(value: *const c_char, bytes: &[u8]) -> Option<Value> {
    if !(is_error_frame_text(bytes) || bytes.starts_with(b"\x1eE1:")) {
        return None;
    }
    if let Some(operations) = ERROR_FACTORY_OPERATIONS.with(|slot| slot.get()) {
        return error_host_value_from_text(value, operations);
    }
    let (name, message) = unsafe { (thaw_error_name(value), thaw_error_message(value)) };
    if name.is_null() || message.is_null() {
        return None;
    }
    let name = string_value(name);
    let message = string_value(message);
    let header = {
        let n = match &name {
            Value::String(text) => text.as_str(),
            _ => "Error",
        };
        let m = match &message {
            Value::String(text) => text.as_str(),
            _ => "",
        };
        if m.is_empty() {
            n.to_string()
        } else {
            format!("{n}: {m}")
        }
    };
    let mut fields = Fields::new();
    fields.insert(b"name".to_vec(), (name).into());
    fields.insert(b"message".to_vec(), (message).into());
    // The frames recorded at construction ride along, so `any`-typed reads of `stack` keep them.
    let frames = unsafe { thaw_error_frames(value) };
    let header = if frames.is_null() {
        header
    } else {
        format!(
            "{header}{}",
            unsafe { CStr::from_ptr(frames) }.to_string_lossy()
        )
    };
    fields.insert(b"stack".to_vec(), (Value::String(header.into())).into());
    let merged = unsafe { thaw_error_with_props(value) };
    let merged = unsafe { CStr::from_ptr(merged) }.to_bytes();
    if let Some(frame) = thaw_arena::error_wire::parse_tagged(merged) {
        add_error_suffix_properties(&mut fields, frame.suffix, true);
    }
    Some(Value::shared_object(fields))
}

const FRAMED_ERROR_NATIVE_LAYOUT: &[u8] = b"thaw.framed-error.v1\0";

thread_local! {
    /// Copied caught-Error text -> the framed identity pointer it was copied from. Valid until the
    /// arena reset that frees the copy, which clears this table.
    static NATIVE_ERROR_TEXT_IDENTITY: std::cell::RefCell<std::collections::HashMap<usize, usize>> =
        std::cell::RefCell::new(std::collections::HashMap::new());
}

fn reset_native_error_text_identity(_: bool) {
    NATIVE_ERROR_TEXT_IDENTITY.with(|table| table.borrow_mut().clear());
}

/// Removes the identity entries of a packet's heap copies with them: a later string that malloc puts at
/// the same address is not that Error.
struct TextIdentityLease([usize; 2]);

impl Drop for TextIdentityLease {
    fn drop(&mut self) {
        let _ = NATIVE_ERROR_TEXT_IDENTITY.try_with(|table| {
            let mut table = table.borrow_mut();
            for copy in self.0 {
                table.remove(&copy);
            }
        });
    }
}

/// Canonical identity pointer of a (possibly copied) caught Error text; every Error side-table
/// lookup keys through this. Non-error strings map to themselves.
#[no_mangle]
pub extern "C" fn thaw_error_canonical_pointer(pointer: *const u8) -> usize {
    let pointer = pointer as usize;
    NATIVE_ERROR_TEXT_IDENTITY
        .with(|table| table.borrow().get(&pointer).copied())
        .or_else(|| thaw_arena::native_error_alias(pointer))
        .unwrap_or(pointer)
}

/// Pointer identity of two string values for `e === err`: a caught Error's text copy maps back to
/// the framed pointer of the thrown Error, so the same Error compares equal; other strings compare
/// by pointer only.
#[no_mangle]
pub unsafe extern "C" fn thaw_str_pointer_same(left: *const u8, right: *const u8) -> u8 {
    if left.is_null() || right.is_null() {
        return 0;
    }
    u8::from(thaw_error_canonical_pointer(left) == thaw_error_canonical_pointer(right))
}

fn host_error_from_result(result: HostHandleResult, operation: &str) -> Option<u64> {
    if !result.error.is_null() {
        let message = to_str(result.error);
        unsafe { thaw_arena::destroy_string(result.error.cast_mut()) };
        set_host_error(message);
        return None;
    }
    if result.value == 0 {
        set_host_error(format!("{operation} returned no Error handle"));
        return None;
    }
    Some(result.value)
}

fn error_host_value_from_text(
    value: *const c_char,
    operations: ErrorFactoryOperations,
) -> Option<Value> {
    let host_operations = HOST_OPERATIONS.with(|slot| slot.get());
    let Some(host_operations) = host_operations else {
        set_host_error("Error factory registered without host operations".into());
        return None;
    };
    let layout = FRAMED_ERROR_NATIVE_LAYOUT.as_ptr().cast();
    // Key and create through the Error's canonical identity, so every copy of one thrown Error
    // resolves to one lease and the lease carries the Error's own properties.
    let canonical = {
        let canon = thaw_error_canonical_pointer(value.cast());
        if canon != value as usize {
            canon
        } else {
            thaw_arena::owned_exception(value)
                .map(|packet| packet.native_error_identity)
                .filter(|&identity| identity != 0)
                .unwrap_or(canon)
        }
    };
    let native_pointer = canonical as *const c_void;
    let arena_owned = thaw_arena::contains_allocation(value as usize)
        || thaw_arena::contains_allocation(canonical);
    let text = if canonical != 0
        && !thaw_arena::is_dead(canonical)
        && unsafe { *(canonical as *const u8) } == 1
    {
        unsafe { thaw_error_json_text(canonical as *const c_char) }
    } else {
        value
    };

    let handle = if arena_owned {
        let result = without_typed_decode_scope(|| (operations.lookup)(native_pointer, layout));
        if !result.error.is_null() {
            let message = to_str(result.error);
            unsafe { thaw_arena::destroy_string(result.error.cast_mut()) };
            set_host_error(message);
            return None;
        }
        (result.value != 0).then_some(result.value)
    } else {
        None
    };
    let handle = match handle {
        Some(handle) => handle,
        None => {
            let candidate = host_error_from_result(
                without_typed_decode_scope(|| (operations.create)(text)),
                "Error factory",
            )?;
            if arena_owned {
                host_error_from_result(
                    without_typed_decode_scope(|| {
                        (operations.intern)(native_pointer, layout, candidate)
                    }),
                    "Error interning",
                )?
            } else {
                candidate
            }
        }
    };
    let value = host_value_from_borrowed_handle(handle);
    without_typed_decode_scope(|| (host_operations.release)(handle));
    match value {
        Some(value @ Value::Host(_)) => {
            // The factory builds a plain `Error`; a user subclass keeps the name its record carries.
            if let Value::Host(lease) = &value {
                let name = unsafe { thaw_error_name(canonical as *const c_char) };
                if !name.is_null() {
                    let name = to_str(name);
                    if !matches!(host_get_property(lease, b"name"), Value::String(current) if current.as_str() == name.as_str())
                    {
                        host_set_property(lease, b"name", &Value::String(name.into()));
                    }
                }
            }
            Some(value)
        }
        _ => {
            set_host_error("Error factory returned a nonobject".into());
            None
        }
    }
}

/// Own properties carried after the frame: `\x02` cause text, `\x03` code text and
/// `\x05` a JSON object of further properties. Strings inside the JSON bag that
/// are themselves framed errors (they start with `\x01`) become Error objects, so
/// `AggregateError.errors` holds real errors.
fn add_error_suffix_properties(fields: &mut Fields, suffix: &[u8], revive: bool) {
    let mut index = 0;
    // `code` goes in after the props bag so bag keys (errno before code) keep their order.
    let mut code = None;
    while index < suffix.len() {
        let marker = suffix[index];
        if !(2..=6).contains(&marker) {
            index += 1;
            continue;
        }
        let end = suffix[index + 1..]
            .iter()
            .position(|byte| (2..=6).contains(byte))
            .map_or(suffix.len(), |offset| index + 1 + offset);
        let segment = &suffix[index + 1..end];
        match marker {
            2 => {
                fields.entry(b"cause".to_vec()).or_insert_with(|| {
                    (Value::String((String::from_utf8_lossy(segment).into_owned()).into())).into()
                });
            }
            3 => code = Some(String::from_utf8_lossy(segment).into_owned()),
            5 => {
                if let Some(bag) = JsonParser::new(segment).parse() {
                    if let Some(object) = bag.as_object() {
                        for (key, value) in object.iter().filter(|(key, _)| !key.starts_with(b"\0"))
                        {
                            let value = if revive {
                                revive_framed_errors((**value).clone())
                            } else {
                                (**value).clone()
                            };
                            // `message`/`stack` overrides replace the derived header values.
                            if key == b"\x02cause" {
                                // The constructor's hidden `cause` (see thaw-runtime errors.rs).
                                fields.insert(b"cause".to_vec(), value.into());
                            } else if key == b"message" || key == b"stack" || key == b"cause" {
                                fields.insert(key.clone(), value.into());
                            } else {
                                fields.entry(key.clone()).or_insert(value.into());
                            }
                        }
                    }
                }
            }
            _ => {}
        }
        index = end;
    }
    if let Some(code) = code {
        fields
            .entry(b"code".to_vec())
            .or_insert((Value::String(code.into())).into());
    }
}

thread_local! {
    /// The Dates of the typed result being revived, keyed by `__thaw_tjs_id__`: one id, one object.
    static REVIVED_DATES: RefCell<Option<HashMap<u64, Value>>> = const { RefCell::new(None) };
}

/// `{"__thaw_tjs_date__": ms}` (`"NaN"` for an Invalid Date) is how thaw-js writes a Date nested in a plain result.
/// With a `__thaw_tjs_id__` too, every marker of one id revives to the same object.
/// Same construction as the graph `d` node (~4365): a branded `{timestamp}` object.
fn revive_tjs_date_marker(value: &Value) -> Option<Value> {
    let fields = value.as_object()?;
    let id = match fields.len() {
        1 => None,
        2 => Some(
            fields
                .get(b"__thaw_tjs_id__".as_slice())?
                .as_f64()
                .filter(|id| id.fract() == 0.0 && *id >= 0.0)? as u64,
        ),
        _ => return None,
    };
    if let Some(id) = id {
        let memo = REVIVED_DATES.with(|dates| {
            dates
                .borrow()
                .as_ref()
                .and_then(|dates| dates.get(&id).cloned())
        });
        if memo.is_some() {
            return memo;
        }
    }
    let timestamp = match &**fields.get(b"__thaw_tjs_date__".as_slice())? {
        number if number.as_f64().is_some() => number.clone(),
        Value::String(text) if text.as_str() == "NaN" => napi_non_finite_value(f64::NAN),
        _ => return None,
    };
    let date = brand_internal_value(Value::shared_object(Fields::from([(
        b"timestamp".to_vec(),
        timestamp,
    )])));
    if let Some(id) = id {
        REVIVED_DATES.with(|dates| {
            if let Some(dates) = dates.borrow_mut().as_mut() {
                dates.insert(id, date.clone());
            }
        });
    }
    Some(date)
}

/// Revives a whole result: framed errors become Errors and Date markers become Dates, with one
/// object per `__thaw_tjs_id__` (the scope is this call's; the recursion below shares it).
fn revive_framed_errors(value: Value) -> Value {
    let outer = REVIVED_DATES.with(|dates| dates.borrow_mut().replace(HashMap::new()));
    let revived = revive_framed_errors_in(value);
    REVIVED_DATES.with(|dates| *dates.borrow_mut() = outer);
    revived
}

fn revive_framed_errors_in(value: Value) -> Value {
    match &value {
        Value::String(text) if is_error_frame_text(text.as_bytes()) => {
            match CString::new(text.as_bytes()) {
                Ok(owned) => {
                    error_value_from_text(owned.as_ptr(), text.as_bytes()).unwrap_or(value)
                }
                Err(_) => value,
            }
        }
        Value::Array(_) => {
            if let Some(mut items) = value.as_array_mut() {
                for item in items.iter_mut() {
                    *item = (revive_framed_errors_in(std::mem::replace(item, Value::Null))).into();
                }
            }
            value
        }
        Value::Object(_) => {
            if let Some(date) = revive_tjs_date_marker(&value) {
                return date;
            }
            if let Some(mut fields) = value.as_object_mut() {
                for item in fields.values_mut() {
                    *item = (revive_framed_errors_in(std::mem::replace(item, Value::Null))).into();
                }
            }
            value
        }
        _ => value,
    }
}

/// Revives framed Error strings in the Json value at `value`, in place, so the pointer (and any
/// object identity inside it) is kept.
fn revive_framed_errors_in_place(value: *mut Value) -> *mut Value {
    if let Some(slot) = unsafe { value.as_mut() } {
        *slot = revive_framed_errors(std::mem::replace(slot, Value::Null));
    }
    value
}

#[no_mangle]
pub extern "C" fn thaw_json_null() -> *mut Value {
    leak(Value::Null)
}

/// A genuine, safe-to-dereference `Json` value representing JS
/// `undefined` (the same `$__thaw_napi_undefined$`-tagged sentinel
/// object `typeof`/`JSON.stringify`/etc. already recognize throughout
/// this module) -- distinct from `thaw_json_null()`. Used for a
/// `Json`-typed array slot whose presence state says "undefined" (see
/// `__thaw_array_set_undefined`, thaw-llvm's `invocations/calls.rs`):
/// that codegen only updates the presence bitmap, so a plain-`Json`-
/// element array previously left the slot's own bytes at whatever the
/// arena allocation zero-initialized them to -- a null pointer a raw
/// (non-state-aware) reader like `.map()`'s fast element-read path, or
/// ordinary `arr[i]` indexing on this element shape, then dereferenced
/// directly, crashing.
#[no_mangle]
pub extern "C" fn thaw_json_undefined() -> *mut Value {
    leak(napi_undefined_value())
}

#[no_mangle]
pub extern "C" fn thaw_json_from_number_array(array: *const u8) -> *mut Value {
    if array.is_null() {
        return leak(Value::shared_array(Vec::new()));
    }
    let length = unsafe { (array as *const i64).read() }.max(0) as usize;
    let values = (0..length)
        .map(|index| {
            let value = unsafe { (array.add(8 + index * 8) as *const f64).read() };
            number_value(value)
        })
        .collect();
    leak(Value::shared_array(values))
}

/// `value` as a plain JSON array, *or* -- if it's shaped
/// `{"type":"Buffer","data":[...]}` (`Buffer.prototype.toJSON()`'s own
/// real shape, and what `__thaw_json_binary_replacer`, thaw-js,
/// produces whenever a live Buffer/TypedArray crosses into a native
/// callback's JSON-encoded arguments) -- its `data` field instead. A
/// native callback parameter declared `Buffer`/`Uint8Array` has already
/// been erased to a plain `Array(F64)` by lowering time
/// (`HirType::Bytes` is a lowering-only distinction, gone by the time
/// any of this runs), so nothing here can tell from the *declared* type
/// alone that the real value is a Buffer -- only the JSON shape itself
/// says so, the same way `__thaw_json_date_reviver` (thaw-js, the
/// JS-side counterpart for a value flowing the *other* direction)
/// recognizes it purely structurally too. Without this, a real Buffer
/// argument reaching a native callback silently decoded as an empty
/// array (`thaw_json_array_length`/`thaw_json_index` both treat a plain
/// JSON object as "not an array" and fall back to their own empty/
/// key-lookup defaults) -- no error, just missing data (found via a real
/// `req.pipe(nativeCallbackDestination)`, busboy's own `defaultStreamHandler`).
/// `.source`/`.flags`/`.lastIndex`/`.global`/etc. read directly on a
/// `RegExp` value stored in an `any`-typed slot -- the wrapper
/// `is_thaw_internal_wrapper` recognizes for `JSON.stringify` also
/// makes every other read of the value opaque, since nothing else in
/// the codebase unwraps `__thaw_regexp__` outside the one place that
/// crosses back into the real JS engine (`__thaw_json_date_reviver`,
/// `platform_globals/dates.js`) -- direct native-compiled property
/// access on an `any`-typed regex never reaches the JS engine at all, so it
/// previously read straight off the wrapper object and got `undefined`
/// for every real regex property. `global`/`ignoreCase`/etc. aren't
/// stored fields on the inner `{source, flags, lastIndex}` object --
/// each is "does `flags` contain this one character", mirroring the
/// identical match table for the statically-typed case
/// (`lower_member_read`, `thaw-hir/src/lower/objects.rs`).
fn regexp_wrapper_property(value: &Value, key: &str) -> Option<Value> {
    if !is_branded_wrapper(value) {
        return None;
    }
    let inner = value
        .as_object()?
        .get(b"__thaw_regexp__".as_slice())?
        .as_object()?;
    if matches!(key, "source" | "flags" | "lastIndex") {
        return Some(
            inner
                .get(key.as_bytes())
                .map(|slot| (**slot).clone())
                .unwrap_or(Value::Null),
        );
    }
    let flag_char = match key {
        "global" => "g",
        "ignoreCase" => "i",
        "multiline" => "m",
        "dotAll" => "s",
        "sticky" => "y",
        "unicode" => "u",
        "unicodeSets" => "v",
        "hasIndices" => "d",
        _ => return None,
    };
    let flags = inner
        .get(b"flags".as_slice())
        .and_then(|v| v.as_str())
        .unwrap_or("");
    Some(Value::Bool(flags.contains(flag_char)))
}

/// `.size` read directly on a `Map`/`Set` value stored in an `any`-typed
/// slot -- the same "sentinel wrapper is write-only" gap
/// `regexp_wrapper_property` fixes for `RegExp`, just for the one
/// property `Map`/`Set` share that doesn't need decoding a whole
/// element/entry back into a native `K`/`V` (which the wrapper alone
/// can't do -- `Map<K, V>`/`Set<T>` are generic, and a bare `Json`-typed
/// receiver carries no record of what `K`/`V` originally were, unlike
/// `RegExp`'s fixed `{source, flags, lastIndex}` shape -- so full,
/// generic method dispatch (`new HirType::Map`/`Set` reconstruction)
/// stays out of reach; `.size` alone just needs the wrapped array's
/// length. (Read-only methods that only need the *array itself*, not
/// a real reconstructed `Map`/`Set`, are a separate story -- see
/// `thaw_json_map_or_set_entries`/`thaw_json_map_or_set_get`/
/// `thaw_json_map_or_set_has`, below.)
fn map_or_set_wrapper_size(value: &Value) -> Option<Value> {
    if !is_branded_wrapper(value) {
        return None;
    }
    let fields = value.as_object()?;
    let entries = fields
        .get(b"__thaw_map_entries__".as_slice())
        .or_else(|| fields.get(b"__thaw_set_values__".as_slice()))?
        .as_array()?;
    Some(Value::Number(entries.len().into()))
}

/// True when `value` is `Map`-shaped (holds `__thaw_map_entries__`, an
/// array of `[key, value]` pairs) rather than `Set`-shaped -- most
/// Stage A read-only methods below (`.get`/`.keys`/`.values`/
/// `.entries`) need to know which of the two conventions applies,
/// since the *shape* of the wrapped array is the same JSON array either
/// way but its *meaning* differs (a flat list of values for a `Set`, a
/// list of pairs for a `Map`).
fn is_map_wrapper(value: &Value) -> bool {
    is_branded_wrapper(value)
        && value
            .as_object()
            .is_some_and(|fields| fields.contains_key(b"__thaw_map_entries__".as_slice()))
}

/// The plain JSON array underlying a `Map`/`Set` value stored in an
/// `any`-typed slot -- `for (const x of anyMapOrSet)` and every Stage A
/// read-only method below build on this single unwrap. Returns a clone
/// of `value` itself, unchanged, for anything that isn't one of the two
/// sentinel shapes (matching this file's established "degrade instead
/// of crash" policy) -- a `for...of` over an ordinary `Json` array is
/// already supported on its own, so this transparently extends that
/// same path to a wrapped one without needing a separate dispatch.
#[no_mangle]
pub extern "C" fn thaw_json_map_or_set_entries(value: *mut Value) -> *mut Value {
    let value = unsafe { &*value };
    if let Value::Host(lease) = value {
        return leak(Value::shared_array(host_enumerate_values(lease, 7)));
    }
    // A string iterates by code point (`[...anyString]`).
    if let Some(text) = value.as_str() {
        return leak(Value::shared_array(
            text.chars()
                .map(|c| Value::String(c.to_string().into()))
                .collect(),
        ));
    }
    let Some(fields) = value.as_object().filter(|_| is_branded_wrapper(value)) else {
        return leak(value.clone());
    };
    let Some(entries) = fields
        .get(b"__thaw_map_entries__".as_slice())
        .or_else(|| fields.get(b"__thaw_set_values__".as_slice()))
    else {
        return leak(value.clone());
    };
    leak((**entries).clone())
}

/// What a `for...of` loop indexes: a live engine array stays itself, so the loop reads `length` and each
/// element as its body changes them; anything else is as `thaw_json_map_or_set_entries`.
#[no_mangle]
pub extern "C" fn thaw_json_for_of_values(value: *mut Value) -> *mut Value {
    if let Value::Host(lease) = unsafe { &*value } {
        if host_query(lease, 4).as_deref() == Some("1") {
            return leak(unsafe { &*value }.clone());
        }
    }
    thaw_json_map_or_set_entries(value)
}

/// `Map.prototype.get`/`.has` (and `Set.prototype.has`) on an `any`-
/// typed receiver -- a linear scan over the unwrapped entries/values
/// array, comparing keys with `thaw_json_object_is`'s own SameValue
/// semantics (the closest existing primitive; real `Map`/`Set` key
/// comparison is SameValueZero, differing from SameValue only for
/// `+0`/`-0`, an edge case not worth a bespoke comparator here). `.get`
/// returns the matched value or the napi-undefined sentinel every
/// other missing-key read in this file already uses; `.has` a plain
/// bool. Both silently answer "not found" for a value that isn't
/// actually Map/Set-shaped (or, for `.get`, one that's Set- rather than
/// Map-shaped, since a real Set has no `.get`), matching this file's
/// established degrade-instead-of-crash policy.
#[no_mangle]
pub extern "C" fn thaw_json_map_or_set_get(value: *const Value, key: *const Value) -> *mut Value {
    let value = unsafe { &*value };
    let key = unsafe { &*key };
    if !is_map_wrapper(value) {
        return leak(napi_undefined_value());
    }
    let Some(entries) = value
        .as_object()
        .and_then(|fields| fields.get(b"__thaw_map_entries__".as_slice()))
        .and_then(|v| v.as_array())
    else {
        return leak(napi_undefined_value());
    };
    for entry in entries {
        let Some([entry_key, entry_value]) = entry
            .as_array()
            .and_then(|pair| <&[Slot; 2]>::try_from(pair.as_slice()).ok())
        else {
            continue;
        };
        if unsafe { thaw_json_same_value_zero(&**entry_key, key) } != 0 {
            return leak((**entry_value).clone());
        }
    }
    leak(napi_undefined_value())
}

#[no_mangle]
pub extern "C" fn thaw_json_map_or_set_has(value: *const Value, key: *const Value) -> u8 {
    let value = unsafe { &*value };
    let key = unsafe { &*key };
    let Some(fields) = value.as_object().filter(|_| is_branded_wrapper(value)) else {
        return 0;
    };
    let entries = fields
        .get(b"__thaw_map_entries__".as_slice())
        .or_else(|| fields.get(b"__thaw_set_values__".as_slice()))
        .and_then(|v| v.as_array());
    let Some(entries) = entries else {
        return 0;
    };
    let is_map = fields.contains_key(b"__thaw_map_entries__".as_slice());
    u8::from(entries.iter().any(|entry| {
        let candidate = if is_map {
            let Some(pair) = entry.as_array() else {
                return false;
            };
            let Some(entry_key) = pair.first() else {
                return false;
            };
            entry_key
        } else {
            entry
        };
        (unsafe { thaw_json_same_value_zero(&**candidate, key) }) != 0
    }))
}

/// Stage B: `.set()`/`.add()`/`.delete()`/`.clear()` on a `Map`/`Set`
/// value stored in `any`. Each one computes and returns a *whole new*
/// sentinel object -- `Json`/`any` values in this compiler are
/// snapshots, not references, so the caller (`map_set_methods.rs`)
/// is the one that writes this back onto the original lvalue; these
/// helpers are pure functions with no mutation of their own. Key/
/// element comparison is `thaw_json_object_is`'s SameValue, same
/// approximation Stage A's `.get`/`.has` already made (real Map/Set
/// use SameValueZero, differing only for `+0`/`-0`).
#[no_mangle]
pub extern "C" fn thaw_json_map_or_set_set(
    value: *const Value,
    key: *const Value,
    new_value: *const Value,
) -> *mut Value {
    let value = unsafe { &*value };
    let key = unsafe { &*key };
    let new_value = unsafe { &*new_value };
    if !is_branded_wrapper(value) {
        return leak(value.clone());
    }
    let Value::Object(fields_rc) = value else {
        return leak(value.clone());
    };
    let mut fields = shared_object_ref_mut(fields_rc);
    let entries_rc = fields
        .entry(b"__thaw_map_entries__".to_vec())
        .or_insert_with(|| (Value::shared_array(Vec::new())).into());
    let Value::Array(entries_rc) = &mut **entries_rc else {
        unreachable!()
    };
    let mut entries = shared_array_ref_mut(entries_rc);
    let existing = entries.iter_mut().find(|entry| {
        entry
            .as_array()
            .and_then(|pair| pair.first())
            .is_some_and(|entry_key| unsafe { thaw_json_same_value_zero(&**entry_key, key) } != 0)
    });
    match existing {
        Some(entry) => {
            *entry =
                Value::shared_array(vec![(key.clone()).into(), (new_value.clone()).into()]).into()
        }
        None => entries.push(
            Value::shared_array(vec![(key.clone()).into(), (new_value.clone()).into()]).into(),
        ),
    }
    leak(value.clone())
}

#[no_mangle]
pub extern "C" fn thaw_json_map_or_set_add(
    value: *const Value,
    element: *const Value,
) -> *mut Value {
    let value = unsafe { &*value };
    let element = unsafe { &*element };
    if !is_branded_wrapper(value) {
        return leak(value.clone());
    }
    let Value::Object(fields_rc) = value else {
        return leak(value.clone());
    };
    let mut fields = shared_object_ref_mut(fields_rc);
    let values_rc = fields
        .entry(b"__thaw_set_values__".to_vec())
        .or_insert_with(|| (Value::shared_array(Vec::new())).into());
    let Value::Array(values_rc) = &mut **values_rc else {
        unreachable!()
    };
    let mut values = shared_array_ref_mut(values_rc);
    let already_present = values
        .iter()
        .any(|candidate| unsafe { thaw_json_same_value_zero(&**candidate, element) } != 0);
    if !already_present {
        values.push((element.clone()).into());
    }
    leak(value.clone())
}

#[no_mangle]
pub extern "C" fn thaw_json_map_or_set_delete(
    value: *const Value,
    key: *const Value,
) -> *mut Value {
    let value = unsafe { &*value };
    let key = unsafe { &*key };
    if !is_branded_wrapper(value) {
        return leak(value.clone());
    }
    let Value::Object(fields_rc) = value else {
        return leak(value.clone());
    };
    let fields = shared_object_ref(fields_rc);
    if let Some(Value::Array(entries_rc)) =
        fields.get(b"__thaw_map_entries__".as_slice()).map(|v| &**v)
    {
        let mut entries = shared_array_ref_mut(entries_rc);
        entries.retain(|entry| {
            let entry_key = entry.as_array().and_then(|pair| pair.first());
            entry_key.is_none_or(
                |entry_key| unsafe { thaw_json_same_value_zero(&**entry_key, key) } == 0,
            )
        });
        return leak(value.clone());
    }
    if let Some(Value::Array(values_rc)) =
        fields.get(b"__thaw_set_values__".as_slice()).map(|v| &**v)
    {
        let mut values = shared_array_ref_mut(values_rc);
        values.retain(|candidate| unsafe { thaw_json_same_value_zero(&**candidate, key) } == 0);
        return leak(value.clone());
    }
    leak(value.clone())
}

#[no_mangle]
pub extern "C" fn thaw_json_map_or_set_clear(value: *const Value) -> *mut Value {
    let value = unsafe { &*value };
    if !is_branded_wrapper(value) {
        return leak(value.clone());
    }
    if let Value::Object(fields_rc) = value {
        let fields = shared_object_ref(fields_rc);
        if let Some(Value::Array(entries_rc)) =
            fields.get(b"__thaw_map_entries__".as_slice()).map(|v| &**v)
        {
            shared_array_ref_mut(entries_rc).clear();
            return leak(value.clone());
        }
        if let Some(Value::Array(values_rc)) =
            fields.get(b"__thaw_set_values__".as_slice()).map(|v| &**v)
        {
            shared_array_ref_mut(values_rc).clear();
            return leak(value.clone());
        }
    }
    leak(value.clone())
}

/// `.keys()`/`.values()`/`.entries()` on a `Map`/`Set` value stored in
/// `any`. Unlike the real, lazy iterator objects the statically-typed
/// case builds (`lower_map_iterator`, thaw-hir's `map_set_methods.rs`),
/// these three return a plain JSON array *eagerly*.
///
/// ponytail: a real lazy iterator (supporting early termination via
/// `.next()`/`.return()`) isn't built for the `any`-typed case -- the
/// upgrade path is the same generator-producer machinery `lower_map_
/// iterator` already has, built from this same unwrapped array instead
/// of typed native fields. This is enough for the overwhelmingly
/// common `for (const k of m.keys())`/`[...m.values()]` usage, which
/// only needs *something* iterable, and an eager array is one.
/// The keys and values of a host `Map`/`Set` (a JS collection, or a native collection viewed
/// from `any`): `(keys, Some(values))` for a Map, `(values, None)` for a Set.
fn host_map_or_set_items(value: &Value) -> Option<(Vec<Slot>, Option<Vec<Slot>>)> {
    let Value::Host(lease) = value else {
        return None;
    };
    match host_query(lease, 24).as_deref() {
        Some("map") => Some((
            host_enumerate_values(lease, 4),
            Some(host_enumerate_values(lease, 6)),
        )),
        Some("set") => Some((host_enumerate_values(lease, 5), None)),
        _ => None,
    }
}

fn map_or_set_keys(value: &Value) -> Vec<Slot> {
    if let Some((keys, _)) = host_map_or_set_items(value) {
        return keys;
    }
    let Some(fields) = value.as_object().filter(|_| is_branded_wrapper(value)) else {
        return Vec::new();
    };
    if let Some(entries) = fields
        .get(b"__thaw_map_entries__".as_slice())
        .and_then(|v| v.as_array())
    {
        return entries
            .iter()
            .filter_map(|entry| entry.as_array()?.first().cloned())
            .collect();
    }
    fields
        .get(b"__thaw_set_values__".as_slice())
        .and_then(|v| v.as_array())
        .cloned()
        .unwrap_or_default()
}

fn map_or_set_values(value: &Value) -> Vec<Slot> {
    if let Some((keys, values)) = host_map_or_set_items(value) {
        return values.unwrap_or(keys);
    }
    let Some(fields) = value.as_object().filter(|_| is_branded_wrapper(value)) else {
        return Vec::new();
    };
    if let Some(entries) = fields
        .get(b"__thaw_map_entries__".as_slice())
        .and_then(|v| v.as_array())
    {
        return entries
            .iter()
            .filter_map(|entry| entry.as_array()?.get(1).cloned())
            .collect();
    }
    fields
        .get(b"__thaw_set_values__".as_slice())
        .and_then(|v| v.as_array())
        .cloned()
        .unwrap_or_default()
}

fn map_or_set_entries_view(value: &Value) -> Vec<Slot> {
    if let Some((keys, values)) = host_map_or_set_items(value) {
        return match values {
            Some(values) => keys
                .into_iter()
                .zip(values)
                .map(|(key, value)| Value::shared_array(vec![key, value]))
                .collect(),
            None => keys
                .into_iter()
                .map(|key| Value::shared_array(vec![key.clone(), key]))
                .collect(),
        };
    }
    let Some(fields) = value.as_object().filter(|_| is_branded_wrapper(value)) else {
        return Vec::new();
    };
    if let Some(entries) = fields
        .get(b"__thaw_map_entries__".as_slice())
        .and_then(|v| v.as_array())
    {
        return entries.clone();
    }
    fields
        .get(b"__thaw_set_values__".as_slice())
        .and_then(|v| v.as_array())
        .map(|values| {
            values
                .iter()
                .map(|value| Value::shared_array(vec![value.clone(), value.clone()]))
                .collect()
        })
        .unwrap_or_default()
}

#[no_mangle]
pub extern "C" fn thaw_json_map_or_set_keys(value: *const Value) -> *mut u8 {
    alloc_pointer_array(
        map_or_set_keys(unsafe { &*value })
            .into_iter()
            .map(|value| {
                Rc::into_raw(Rc::<Value>::new(value.into_value()))
                    .cast_mut()
                    .cast()
            })
            .collect(),
    )
}

#[no_mangle]
pub extern "C" fn thaw_json_map_or_set_values(value: *const Value) -> *mut u8 {
    alloc_pointer_array(
        map_or_set_values(unsafe { &*value })
            .into_iter()
            .map(|value| {
                Rc::into_raw(Rc::<Value>::new(value.into_value()))
                    .cast_mut()
                    .cast()
            })
            .collect(),
    )
}

#[no_mangle]
pub extern "C" fn thaw_json_map_or_set_entries_view(value: *const Value) -> *mut u8 {
    alloc_pointer_array(
        map_or_set_entries_view(unsafe { &*value })
            .into_iter()
            .map(|value| {
                Rc::into_raw(Rc::<Value>::new(value.into_value()))
                    .cast_mut()
                    .cast()
            })
            .collect(),
    )
}

fn json_array_or_buffer_data(value: &Value) -> Option<std::borrow::Cow<'_, [Slot]>> {
    use std::borrow::Cow;
    if is_graph_plain_object(value) {
        return value
            .as_array()
            .map(|array| Cow::Borrowed(array.as_slice()));
    }
    if let Some(array) = value.as_array() {
        return Some(Cow::Borrowed(array.as_slice()));
    }
    if let Value::Bytes(bytes) = value {
        // A copy: only the length-and-read callers use this, writes go through the view.
        if bytes.typed != 0 {
            return Some(Cow::Owned(
                (0..bytes.len())
                    .filter_map(|index| bytes.typed_elem(index))
                    .map(|elem| match elem {
                        Ok(n) => number_value(n),
                        Err(digits) => Value::BigInt(digits),
                    })
                    .collect(),
            ));
        }
        return Some(Cow::Owned(
            bytes
                .bytes()
                .iter()
                .map(|&byte| number_value(f64::from(byte)))
                .collect(),
        ));
    }
    let fields = value.as_object()?;
    if fields.get(b"type".as_slice()).and_then(|v| v.as_str()) != Some("Buffer") {
        return None;
    }
    fields
        .get(b"data".as_slice())?
        .as_array()
        .map(|array| Cow::Borrowed(array.as_slice()))
}

/// A `Bytes` result as a byte view record: a thaw-js `Uint8Array`/`Buffer` lease is viewed in place (the store
/// pinned until the record is reclaimed), anything else is decoded as `thaw_json_to_number_array` does (the caller
/// narrows an `f64`-slot array with `thaw_bytes_from_array`, which passes a view through).
#[no_mangle]
pub extern "C" fn thaw_json_to_bytes_or_array(value: *mut Value) -> *mut u8 {
    if engine_is_thaw_js() {
        if let Some(Value::Host(lease)) = unsafe { value.as_ref() } {
            if let Some(view) = host_buffer_view(lease) {
                return view as *mut u8;
            }
        }
    }
    thaw_json_to_number_array(value)
}

#[no_mangle]
pub extern "C" fn thaw_json_to_number_array(value: *mut Value) -> *mut u8 {
    if let Some(Value::Host(lease)) = unsafe { value.as_ref() } {
        if engine_is_thaw_js()
            && host_query(lease, 4).as_deref() != Some("1")
            && host_query(lease, 11).as_deref() == Some("1")
        {
            if HOST_ERROR.with(|error| error.borrow().is_some()) {
                return std::ptr::null_mut();
            }
            if let Some(hex) = host_query(lease, 36) {
                let digits = hex.as_bytes();
                let output = thaw_arena::thaw_arena_alloc(8 + digits.len() / 2 * 8, 8);
                if output.is_null() {
                    return output;
                }
                let nibble = |byte: u8| {
                    f64::from(if byte > b'9' {
                        byte - b'a' + 10
                    } else {
                        byte - b'0'
                    })
                };
                unsafe { (output as *mut i64).write((digits.len() / 2) as i64) };
                for (index, pair) in digits.as_chunks::<2>().0.iter().enumerate() {
                    let value = nibble(pair[0]) * 16.0 + nibble(pair[1]);
                    unsafe { (output.add(8 + index * 8) as *mut f64).write(value) };
                }
                return output;
            }
            if HOST_ERROR.with(|error| error.borrow().is_some()) {
                return std::ptr::null_mut();
            }
        }
        // thaw-js: an ArrayBuffer lease (a digest result) converts to its bytes where a number[] is requested
        if engine_is_thaw_js()
            && host_query(lease, 4).as_deref() != Some("1")
            && host_query(lease, 11).as_deref() != Some("1")
        {
            if HOST_ERROR.with(|error| error.borrow().is_some()) {
                return std::ptr::null_mut();
            }
            let bytes = host_query(lease, 31)
                .and_then(|text| JsonParser::new(text.as_bytes()).parse())
                .and_then(|parsed| {
                    parsed.as_array().map(|items| {
                        items
                            .iter()
                            .map(|item| item.as_f64().unwrap_or(0.0))
                            .collect::<Vec<f64>>()
                    })
                });
            if HOST_ERROR.with(|error| error.borrow().is_some()) {
                return std::ptr::null_mut();
            }
            if let Some(values) = bytes {
                let output = thaw_arena::thaw_arena_alloc(8 + values.len() * 8, 8);
                if output.is_null() {
                    return output;
                }
                unsafe { (output as *mut i64).write(values.len() as i64) };
                for (index, value) in values.iter().enumerate() {
                    unsafe { (output.add(8 + index * 8) as *mut f64).write(*value) };
                }
                return output;
            }
        }
        let length = thaw_json_array_length(value);
        if HOST_ERROR.with(|error| error.borrow().is_some()) {
            return std::ptr::null_mut();
        }
        let mut values = Vec::new();
        if values.try_reserve_exact(length as usize).is_err() {
            set_host_error("Unable to allocate host array".into());
            return std::ptr::null_mut();
        }
        for index in 0..length as usize {
            let key = index.to_string();
            let element = host_get_property(lease, key.as_bytes());
            if HOST_ERROR.with(|error| error.borrow().is_some()) {
                return std::ptr::null_mut();
            }
            values.push(element.as_f64().unwrap_or(0.0));
        }
        let output = thaw_arena::thaw_arena_alloc(8 + values.len() * 8, 8);
        if output.is_null() {
            return output;
        }
        unsafe { (output as *mut i64).write(length) };
        for (index, value) in values.iter().enumerate() {
            unsafe { (output.add(8 + index * 8) as *mut f64).write(*value) };
        }
        return output;
    }
    let values = unsafe { value.as_ref() }
        .and_then(json_array_or_buffer_data)
        .map(std::borrow::Cow::into_owned)
        .unwrap_or_default();
    let output = thaw_arena::thaw_arena_alloc(8 + values.len() * 8, 8);
    if output.is_null() {
        return output;
    }
    unsafe { (output as *mut i64).write(values.len() as i64) };
    for (index, value) in values.iter().enumerate() {
        unsafe {
            (output.add(8 + index * 8) as *mut f64).write(value.as_f64().unwrap_or(0.0));
        }
    }
    output
}

#[no_mangle]
pub extern "C" fn thaw_json_array_length(value: *mut Value) -> i64 {
    let Some(value) = (unsafe { value.as_ref() }) else {
        return 0;
    };
    if let Value::Host(lease) = value {
        let is_array = host_query(lease, 4);
        if HOST_ERROR.with(|error| error.borrow().is_some()) {
            return 0;
        }
        if is_array.as_deref() != Some("1") {
            let is_buffer = host_query(lease, 11);
            if HOST_ERROR.with(|error| error.borrow().is_some())
                || is_buffer.as_deref() != Some("1")
            {
                return 0;
            }
        }
        let length = host_get_property(lease, b"length");
        if HOST_ERROR.with(|error| error.borrow().is_some()) {
            return 0;
        }
        let Some(length) = length.as_f64() else {
            set_host_error("Invalid host array length".into());
            return 0;
        };
        if !length.is_finite()
            || length.fract() != 0.0
            || !(0.0..=u32::MAX as f64).contains(&length)
        {
            set_host_error("Invalid host array length".into());
            return 0;
        }
        return length as i64;
    }
    if let Value::Bytes(bytes) = value {
        return bytes.len() as i64;
    }
    if let Value::Bytes(bytes) = value {
        return bytes.len() as i64;
    }
    json_array_or_buffer_data(value).map_or(0, |values| values.len() as i64)
}

/// Appends every element of `other` (a Json array) to `array`: the spread of a
/// native rest array into a JS callback's argument list.
#[no_mangle]
pub extern "C" fn thaw_json_array_extend(array: *mut Value, other: *mut Value) {
    let Some(extra) = (unsafe { other.as_ref() })
        .and_then(|v| v.as_array())
        .map(|items| items.to_vec())
    else {
        return;
    };
    if let Some(mut items) = (unsafe { array.as_ref() }).and_then(|v| v.as_array_mut()) {
        items.extend(extra);
    }
}

/// Replaces the elements of Json array `target` in place with those of `source`
/// and returns `target`: write-back for an array method run on a decoded copy.
// ponytail: a live host (JS-owned) array target is left unchanged; write it back through the host if that is ever needed.
#[no_mangle]
pub extern "C" fn thaw_json_array_assign(target: *mut Value, source: *mut Value) -> *mut Value {
    let Some(items) = (unsafe { source.as_ref() })
        .and_then(|v| v.as_array())
        .map(|items| items.to_vec())
    else {
        return target;
    };
    if let Some(mut slot) = (unsafe { target.as_ref() }).and_then(|v| v.as_array_mut()) {
        *slot = items;
    }
    target
}

#[no_mangle]
pub extern "C" fn thaw_json_array_slice(value: *mut Value, start: i64) -> *mut Value {
    // A live JS array (a nested value of a native `any` wrapper) is read through its host.
    if let Some(Value::Host(lease)) = unsafe { value.as_ref() } {
        // Array rest uses the iterator protocol: unlike Object.values, the array
        // iterator visits holes and yields `undefined` for them.
        let items = host_enumerate_values(lease, 7)
            .into_iter()
            .skip(start.max(0) as usize)
            .collect();
        return track_typed_decode_child(leak(Value::shared_array(items)));
    }
    let start = start.max(0) as usize;
    let values = match unsafe { value.as_ref() } {
        Some(Value::Array(source)) => (start..shared_array_ref(source).len())
            .map(|index| {
                if array_has_index(source, index) {
                    shared_array_ref(source)[index].clone()
                } else {
                    (napi_undefined_value()).into()
                }
            })
            .collect(),
        _ => Vec::new(),
    };
    track_typed_decode_child(leak(Value::shared_array(values)))
}

#[no_mangle]
pub extern "C" fn thaw_json_object_new() -> *mut Value {
    leak(Value::shared_object(Fields::new()))
}

/// `(pointer -> (lease handle, lease), lease handle -> pointer)`.
type NativeIdentities = (
    HashMap<usize, (u64, std::rc::Weak<HostLease>)>,
    HashMap<u64, usize>,
);

thread_local! {
    /// Native object pointer -> the JS lease it was projected to (`any`), and the reverse by lease
    /// handle. An entry is deleted when that lease is released (`HostLease::drop`), so a pointer
    /// can never be matched against a lease that no longer stands for it.
    static NATIVE_IDENTITIES: RefCell<NativeIdentities> =
        RefCell::new((HashMap::new(), HashMap::new()));
}

/// Deletes the identity entry of a released lease.
fn forget_native_identity(handle: u64) {
    // `try_with`: a lease can drop during thread teardown, after the table is gone.
    let _ = NATIVE_IDENTITIES.try_with(|table| {
        if let Ok(mut table) = table.try_borrow_mut() {
            let (by_pointer, by_handle) = &mut *table;
            // Several `HostLease`s can stand for one handle: only the drop of the registered
            // one (its `Rc` is already dead here) deletes the entry.
            if let Some(&pointer) = by_handle.get(&handle) {
                if by_pointer
                    .get(&pointer)
                    .is_some_and(|(held, weak)| *held == handle && weak.strong_count() == 0)
                {
                    by_pointer.remove(&pointer);
                    by_handle.remove(&handle);
                }
            }
        }
    });
}

/// Remembers that the JS lease `json` is the projection of the native object at `pointer`; returns `json`.
#[no_mangle]
pub extern "C" fn thaw_json_native_identity_register(
    pointer: *mut u8,
    json: *mut Value,
) -> *mut Value {
    // SAFETY: the compiler passes a live Json box.
    if let (false, Some(Value::Host(lease))) = (pointer.is_null(), unsafe { json.as_ref() }) {
        NATIVE_IDENTITIES.with(|table| {
            let (by_pointer, by_handle) = &mut *table.borrow_mut();
            if let Some((old, _)) =
                by_pointer.insert(pointer as usize, (lease.handle, Rc::downgrade(lease)))
            {
                by_handle.remove(&old);
            }
            by_handle.insert(lease.handle, pointer as usize);
        });
    }
    json
}

/// The live JS lease projected from the native object at `pointer` (a new box sharing it), or null.
#[no_mangle]
pub extern "C" fn thaw_json_native_identity_get(pointer: *mut u8) -> *mut Value {
    NATIVE_IDENTITIES.with(|table| {
        match table
            .borrow()
            .0
            .get(&(pointer as usize))
            .and_then(|(_, weak)| weak.upgrade())
        {
            Some(lease) => leak(Value::Host(lease)),
            None => std::ptr::null_mut(),
        }
    })
}

/// A native fixed-layout owner wrapper without accessors (`any` object literal) cannot grow,
/// lose a key, or hold `undefined` in a typed field. A dynamic (`any`) value built from one is
/// therefore its own mutable native copy (the old snapshot representation, now with real
/// contents); nested objects stay live unless they are wrappers themselves.
fn materialize_native_wrapper(value: Value) -> Value {
    let Value::Host(lease) = &value else {
        return value;
    };
    if host_query(lease, 17).as_deref() != Some("1") {
        return value;
    }
    let entries = host_enumerable_entries(lease);
    if HOST_ERROR.with(|error| error.borrow().is_some()) {
        return value;
    }
    // The owner's integrity state (freeze/seal/preventExtensions) is keyed by pointer identity in
    // thaw-runtime; carry it onto the copy so it survives crossing into `any`.
    let operation = if host_query(lease, 18).as_deref() == Some("1") {
        3
    } else if host_query(lease, 19).as_deref() == Some("1") {
        2
    } else if host_query(lease, 20).as_deref() == Some("1") {
        1
    } else {
        0
    };
    let copy = Value::shared_object(
        entries
            .into_iter()
            .map(|(key, item)| (key, materialize_native_wrapper(item)))
            .collect(),
    );
    if operation != 0 {
        // SAFETY: `copy` is a live Value; the key is its shared-container identity.
        unsafe { thaw_object_set_state(thaw_json_state_key(&copy), operation) };
    }
    copy
}

fn object_insert(object: *mut Value, key: *const c_char, value: Value) {
    let key = to_key(key);
    if let Some(Value::Host(lease)) = unsafe { object.as_ref() } {
        host_set_property(lease, &key, &value);
        return;
    }
    if let Some(error) = unsafe { object.as_ref() }.and_then(error_ref) {
        set_error_prop(error, &key, &value);
        return;
    }
    if !object_writable(object, &key) {
        return;
    }
    if let (Some(Value::Array(items)), b"length") = (unsafe { object.as_ref() }, key.as_slice()) {
        // `array.length = n` truncates, or extends with holes.
        if let Some(length) = value
            .as_f64()
            .filter(|n| n.is_finite() && *n >= 0.0 && n.fract() == 0.0 && *n <= u32::MAX as f64)
        {
            let length = length as usize;
            let old = shared_array_ref(items).len();
            if length > old {
                mark_array_holes(items, old..length);
            }
            shared_array_ref_mut(items).resize(length, (napi_undefined_value()).into());
        }
        return;
    }
    if let Some(mut fields) = (unsafe { object.as_ref() }).and_then(|v| v.as_object_mut()) {
        fields.insert(key, (value).into());
    }
}

#[no_mangle]
pub extern "C" fn thaw_json_object_set_number(object: *mut Value, key: *const c_char, value: f64) {
    object_insert(object, key, number_value(value));
}

#[no_mangle]
pub extern "C" fn thaw_json_object_set_string(
    object: *mut Value,
    key: *const c_char,
    value: *const c_char,
) {
    object_insert(object, key, string_value(value));
}

#[no_mangle]
pub extern "C" fn thaw_json_object_set_bool(object: *mut Value, key: *const c_char, value: u8) {
    object_insert(object, key, Value::Bool(value != 0));
}

#[no_mangle]
pub extern "C" fn thaw_json_object_set_json(
    object: *mut Value,
    key: *const c_char,
    value: *mut Value,
) {
    object_insert(
        object,
        key,
        unsafe { value.as_ref() }.cloned().unwrap_or(Value::Null),
    );
}

/// # Safety
///
/// `value` must be a pointer returned by this module and must not be used again.
#[no_mangle]
pub unsafe extern "C" fn thaw_json_object_set_json_owned(
    object: *mut Value,
    key: *const c_char,
    value: *mut Value,
) {
    if exception_json_root_is_pinned(value) {
        let copy = unsafe { value.as_ref() }.cloned().unwrap_or(Value::Null);
        object_insert(object, key, copy);
        unsafe { thaw_json_destroy(value) };
    } else {
        object_insert(object, key, unsafe { consume_owned_json_value(value) });
    }
}

#[no_mangle]
pub extern "C" fn thaw_json_object_delete(object: *mut Value, key: *const c_char) -> u8 {
    let Some(value) = (unsafe { object.as_ref() }) else {
        return 0;
    };
    if let Value::Host(lease) = value {
        return u8::from(host_property_predicate(lease, &to_key(key), 2));
    }
    if matches!(value, Value::Null) || is_napi_undefined(value) {
        return 0;
    }
    let key = to_key(key);
    if let Some(error) = error_ref(value) {
        return u8::from(
            CString::new(key)
                .is_ok_and(|key| unsafe { thaw_error_delete_prop(error, key.as_ptr()) }),
        );
    }
    if json_has_own_value(value, &key)
        && unsafe { thaw_object_state(thaw_json_state_key(object), 1) }
    {
        return 0;
    }
    if let Value::Array(items) = value {
        if key.as_slice() == b"length" {
            return 0;
        }
        if let Some(index) = array_index_key(&key) {
            let index = index as usize;
            if array_has_index(items, index) {
                mark_array_holes(items, std::iter::once(index));
                shared_array_ref_mut(items)[index] = (napi_undefined_value()).into();
            }
        }
        return 1;
    }
    if let Some(mut fields) = (unsafe { object.as_ref() }).and_then(|v| v.as_object_mut()) {
        // `serde_json::Map::remove` (with the `preserve_order` feature
        // this crate builds with) is `swap_remove` -- it moves the map's
        // last entry into the removed slot instead of shifting the
        // rest down, silently reordering every remaining key. Real JS
        // objects preserve string-key insertion order (`delete obj.a`
        // never reorders `b`/`c`/`d`), and this matters to every
        // consumer that walks the object's own key order: `Object.
        // keys`/`JSON.stringify`/for-in/the destructuring `...rest`
        // pattern (`crates/thaw-hir/src/lower/destructuring.rs`'s
        // `lower_dictionary_object_rest`, which builds its rest object
        // by deleting the destructured keys from a full copy). Use the
        // order-preserving removal instead.
        if fields.shift_remove(&key).is_some() && key.as_slice() == b"stack" {
            if let Value::Object(shared) = value {
                note_stack_deleted(shared);
            }
        }
    }
    1
}

type WeakSharedObject = std::rc::Weak<SharedValue<Fields>>;

thread_local! {
    /// Json objects whose own `stack` was deleted (`delete e.stack` on a promoted caught Error):
    /// the object, weakly, so a dead one never matches a reused address.
    static DELETED_STACKS: std::cell::RefCell<Vec<WeakSharedObject>> =
        const { std::cell::RefCell::new(Vec::new()) };
}

fn note_stack_deleted(object: &SharedObject) {
    DELETED_STACKS.with(|deleted| {
        let mut deleted = deleted.borrow_mut();
        deleted.retain(|weak| weak.strong_count() > 0);
        if !deleted
            .iter()
            .any(|weak| weak.as_ptr() == Rc::as_ptr(object))
        {
            deleted.push(Rc::downgrade(object));
        }
    });
}

fn stack_was_deleted(object: &SharedObject) -> bool {
    DELETED_STACKS.with(|deleted| {
        deleted
            .borrow()
            .iter()
            .any(|weak| weak.as_ptr() == Rc::as_ptr(object) && weak.strong_count() > 0)
    })
}

#[no_mangle]
/// # Safety
///
/// `target` and `source` must be null or point to valid JSON values.
pub unsafe extern "C" fn thaw_json_object_assign(
    target: *mut Value,
    source: *const Value,
) -> *mut Value {
    ASSIGN_ERROR.with(|error| error.set(false));
    if !matches!(
        unsafe { target.as_ref() },
        Some(Value::Object(_) | Value::Host(_))
    ) {
        return target;
    }
    let Some(source) = (unsafe { source.as_ref() }) else {
        return target;
    };
    // Real `Object.assign`/object-literal-spread semantics: `null`/
    // `undefined` sources are silently skipped (never an error, matching
    // `Object.assign({}, null, undefined, {a: 1})` -> `{a: 1}`) -- this
    // wasn't just a `.assign()` gap either: copying the napi-undefined
    // sentinel (`is_napi_undefined`) object's own `$__thaw_napi_undefined
    // $` tracking key straight into `target_fields` (previously, since
    // it *is* structurally a `Value::Object`) corrupted the whole target
    // into something every other `is_napi_undefined` check then saw as
    // itself being `undefined` -- observed via `{...maybeUndefined,
    // b: 2}` silently losing every field, not just the nullish source's
    // absence of any.
    if matches!(source, Value::Null) || is_napi_undefined(source) {
        return target;
    }
    if let Some(Value::Host(lease)) = unsafe { target.as_ref() } {
        for (key, value) in enumerable_entries(source) {
            host_set_property(lease, &key, &value);
        }
        return target;
    }
    for (key, value) in enumerable_entries(source) {
        if !object_writable(target, &key) {
            ASSIGN_ERROR.with(|error| error.set(true));
            break;
        }
        if let Some(mut fields) = (unsafe { target.as_ref() }).and_then(|v| v.as_object_mut()) {
            fields.insert(key, (value).into());
        }
    }
    target
}

/// The TypeError text of a blocked write to a frozen/sealed/non-extensible class instance's store: kind 0 is an
/// assignment to an existing key of a frozen object, kind 1 is the addition of a new key. The text is leaked (an
/// error path, once per throw).
#[unsafe(no_mangle)]
pub unsafe extern "C" fn thaw_json_write_blocked_message(
    kind: u8,
    owner: *const c_char,
    key: *const c_char,
) -> *const c_char {
    let text = |pointer: *const c_char| {
        if pointer.is_null() {
            String::new()
        } else {
            String::from_utf8_lossy(unsafe { CStr::from_ptr(pointer) }.to_bytes()).into_owned()
        }
    };
    let (owner, key) = (text(owner), text(key));
    let message = if kind == 0 {
        format!("Cannot assign to read only property '{key}' of object '#<{owner}>'")
    } else {
        format!("Cannot add property {key}, object is not extensible")
    };
    CString::new(message.replace('\0', "")).map_or(std::ptr::null(), |text| text.into_raw())
}

/// Merges the entries of a class instance's index-signature store into its declared-field record `target`.
/// `anchors` maps a declared field name to how many store entries had been inserted when that field was
/// initialized (a derived class's fields are defined after its base constructor's store writes), so the
/// store entries below that count come before the field, as in the engine. A null/empty `anchors` appends
/// the whole store after the declared fields.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn thaw_json_object_merge_store(
    target: *mut Value,
    store: *const Value,
    anchors: *const Value,
) {
    let (Some(target), Some(store)) = (unsafe { target.as_ref() }, unsafe { store.as_ref() })
    else {
        return;
    };
    let entries = enumerable_entries(store);
    if entries.is_empty() {
        return;
    }
    let counts: std::collections::HashMap<Vec<u8>, usize> = match unsafe { anchors.as_ref() } {
        Some(anchors) => enumerable_entries(anchors)
            .into_iter()
            .filter_map(|(key, value)| Some((key, value.as_f64()? as usize)))
            .collect(),
        None => std::collections::HashMap::new(),
    };
    let Some(mut fields) = target.as_object_mut() else {
        return;
    };
    let declared: Vec<(Vec<u8>, Value)> = fields
        .iter()
        .map(|(key, value)| (key.clone(), (**value).clone()))
        .collect();
    fields.clear();
    let mut taken = 0;
    for (key, value) in declared {
        if let Some(&count) = counts.get(&key) {
            while taken < count.min(entries.len()) {
                fields.insert(entries[taken].0.clone(), (entries[taken].1.clone()).into());
                taken += 1;
            }
        }
        fields.insert(key, (value).into());
    }
    for (key, value) in &entries[taken..] {
        fields.insert(key.clone(), (value.clone()).into());
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn engine_defaults_to_none_and_set_one_selects_thaw_js() {
        assert!(!super::engine_is_thaw_js());
        super::thaw_json_set_js_engine(1);
        assert!(super::engine_is_thaw_js());
        super::thaw_json_set_js_engine(0);
        assert!(!super::engine_is_thaw_js());
    }

    #[test]
    fn error_inspect_prints_props_and_a_stack_override_like_node() {
        unsafe extern "C" {
            fn thaw_error_frame(name: *const c_char, message: *const c_char) -> *const c_char;
            fn thaw_error_set_prop(
                error: *const c_char,
                key: *const c_char,
                json: *const c_char,
            ) -> bool;
        }
        std::thread::spawn(move || {
            let c = |text: &str| CString::new(text).unwrap();
            let set = |error, key: &str, json: &str| unsafe {
                thaw_error_set_prop(error, c(key).as_ptr(), c(json).as_ptr())
            };
            let inspect = |error| to_str(unsafe { thaw_error_inspect(error) });
            let error = unsafe { thaw_error_frame(c("Error").as_ptr(), c("boom").as_ptr()) };
            assert_eq!(inspect(error), "Error: boom");
            assert!(set(error, "code", "\"E_X\""));
            assert_eq!(inspect(error), "[Error: boom] { code: 'E_X' }");
            assert!(set(error, "stack", "\"Error: boom\\n    at x (y:1:1)\""));
            assert_eq!(
                inspect(error),
                "Error: boom\n    at x (y:1:1) {\n  code: 'E_X'\n}"
            );
            // A copy of the text carries the props with it (a Json string value).
            let copy = unsafe { thaw_error_with_props(error) };
            assert_eq!(inspect(copy), inspect(error));
        })
        .join()
        .unwrap();
    }

    // A thaw-js Error cause is a one-key marker naming a host lease (handle 3). That lease's
    // `\0id` is the native Error's identity: the inner Error pointer (set per test). Handle 4 is
    // dead (retain fails), handle 5 has no `\0id`.
    thread_local! {
        static CAUSE_TEST_ID: Cell<usize> = const { Cell::new(0) };
    }

    extern "C" fn cause_test_retain(handle: u64) -> u8 {
        u8::from(handle != 4)
    }

    extern "C" fn cause_test_get(handle: u64, key: *const c_char) -> HostHandleResult {
        let key = unsafe { CStr::from_ptr(key) }.to_str().unwrap();
        let value = match (handle, key) {
            (3, "\"\\u0000id\"") => 900,
            _ => 0,
        };
        HostHandleResult {
            value,
            error: std::ptr::null(),
        }
    }

    extern "C" fn cause_test_query(handle: u64, operation: u8) -> HostTextResult {
        let text = match (handle, operation) {
            (900, 0) => "number".to_string(),
            (900, 10) => CAUSE_TEST_ID.with(Cell::get).to_string(),
            (3, 0) => "object".to_string(),
            _ => String::new(),
        };
        HostTextResult {
            value: thaw_arena::owned_string(text),
            error: std::ptr::null(),
        }
    }

    extern "C" fn enumerate_test_text(_handle: u64, _operation: u8) -> HostTextResult {
        HostTextResult {
            value: thaw_arena::owned_string(
                r#"{"root":{"r":0},"nodes":[{"a":[{"v":"a"},{"v":"b"}]}],"leases":[],"napiLeases":[]}"#,
            ),
            error: std::ptr::null(),
        }
    }

    /// With arena reclaim armed the decoded graph root is arena-owned: enumerating a host value must untrack it
    /// rather than free it behind the arena's back (the reset would free it a second time).
    #[test]
    fn host_enumeration_does_not_leave_a_dangling_arena_owned_root() {
        thaw_arena::thaw_arena_enable_tracing();
        thaw_arena::arm_reclaim();
        HOST_OPERATIONS.with(|slot| {
            slot.set(Some(HostOperations {
                retain: cause_test_retain,
                release: factory_test_release,
                get: cause_test_get,
                query: cause_test_query,
                date_set: unused_typed_scope_date,
                set: unused_typed_scope_set,
                predicate: unused_typed_scope_predicate,
                enumerate: enumerate_test_text,
            }))
        });
        let lease = HostLease {
            handle: 5,
            release: factory_test_release,
            error_frame: Default::default(),
        };
        let before = arena_owned_roots(|roots| roots.borrow().len());
        let items = host_enumerate_values(&lease, 4);
        assert_eq!(items.len(), 2);
        let after = arena_owned_roots(|roots| roots.borrow().len());
        assert_eq!(before, after, "the consumed root must not stay registered");
        std::mem::forget(lease);
    }

    fn install_cause_test_host_operations() {
        HOST_OPERATIONS.with(|slot| {
            slot.set(Some(HostOperations {
                retain: cause_test_retain,
                release: factory_test_release,
                get: cause_test_get,
                query: cause_test_query,
                date_set: unused_typed_scope_date,
                set: unused_typed_scope_set,
                predicate: unused_typed_scope_predicate,
                enumerate: unused_typed_scope_text,
            }))
        });
    }

    /// A framed Error whose stack is overridden to `stack` (a `\u{5}` bag entry).
    fn cause_test_error(message: &str, stack: &str) -> *const c_char {
        unsafe extern "C" {
            fn thaw_error_frame(name: *const c_char, message: *const c_char) -> *const c_char;
        }
        let message = CString::new(message).unwrap();
        let error = unsafe { thaw_error_frame(c"Error".as_ptr(), message.as_ptr()) };
        cause_test_set_prop(
            error,
            "stack",
            &format!("\"{}\"", stack.replace('\n', "\\n")),
        );
        error
    }

    fn cause_test_set_prop(error: *const c_char, key: &str, json: &str) {
        unsafe extern "C" {
            fn thaw_error_set_prop(
                error: *const c_char,
                key: *const c_char,
                json: *const c_char,
            ) -> bool;
        }
        let key = CString::new(key).unwrap();
        let json = CString::new(json).unwrap();
        assert!(unsafe { thaw_error_set_prop(error, key.as_ptr(), json.as_ptr()) });
    }

    fn cause_test_console_inspect(error: *const c_char) -> String {
        unsafe extern "C" {
            fn thaw_error_console_inspect(value: *const c_char) -> *const c_char;
        }
        to_str(unsafe { thaw_error_console_inspect(error) })
    }

    const CAUSE_TEST_OUTER: &str = "Error: outer\n    at c (x:3:1)\n    at b (x:2:1)";
    const CAUSE_TEST_INNER: &str = "Error: inner\n    at a (x:1:1)\n    at b (x:2:1)";

    // Node 22: `console.log(outer)` with `cause: inner` (recorded).
    #[test]
    fn a_marker_cause_prints_the_native_error_it_stands_for() {
        std::thread::spawn(|| {
            install_cause_test_host_operations();
            thaw_json_set_js_engine(1);
            let inner = cause_test_error("inner", CAUSE_TEST_INNER);
            CAUSE_TEST_ID.with(|id| id.set(inner as usize));
            let outer = cause_test_error("outer", CAUSE_TEST_OUTER);
            cause_test_set_prop(outer, "\u{2}cause", r#"{"__thaw_tjs_handle__":3}"#);
            assert_eq!(
                cause_test_console_inspect(outer),
                "Error: outer\n    at c (x:3:1)\n    at b (x:2:1) {\n  [cause]: Error: inner\n      at a (x:1:1)\n      at b (x:2:1)\n}"
            );
            thaw_json_set_js_engine(0);
        })
        .join()
        .unwrap();
    }

    // The same marker as an enumerable own prop prints like the cause does (Node 22, recorded).
    #[test]
    fn a_marker_enumerable_prop_prints_the_native_error_it_stands_for() {
        std::thread::spawn(|| {
            install_cause_test_host_operations();
            thaw_json_set_js_engine(1);
            let inner = cause_test_error("inner", CAUSE_TEST_INNER);
            CAUSE_TEST_ID.with(|id| id.set(inner as usize));
            let outer = cause_test_error("outer", CAUSE_TEST_OUTER);
            cause_test_set_prop(outer, "wrapped", r#"{"__thaw_tjs_handle__":3}"#);
            assert_eq!(
                cause_test_console_inspect(outer),
                "Error: outer\n    at c (x:3:1)\n    at b (x:2:1) {\n  wrapped: Error: inner\n      at a (x:1:1)\n      at b (x:2:1)\n}"
            );
            thaw_json_set_js_engine(0);
        })
        .join()
        .unwrap();
    }

    // Gate pin: under the default (no engine) the marker is never resolved, so the text is unchanged.
    #[test]
    fn a_marker_cause_under_the_default_engine_prints_the_marker_text() {
        std::thread::spawn(|| {
            install_cause_test_host_operations();
            thaw_json_set_js_engine(0);
            let inner = cause_test_error("inner", CAUSE_TEST_INNER);
            CAUSE_TEST_ID.with(|id| id.set(inner as usize));
            let outer = cause_test_error("outer", CAUSE_TEST_OUTER);
            cause_test_set_prop(outer, "\u{2}cause", r#"{"__thaw_tjs_handle__":3}"#);
            assert_eq!(
                cause_test_console_inspect(outer),
                "Error: outer\n    at c (x:3:1)\n    at b (x:2:1) {\n  [cause]: { __thaw_tjs_handle__: 3 }\n}"
            );
        })
        .join()
        .unwrap();
    }

    // A dead handle (retain fails) and a lease without `\0id` fall back to the old text: no panic.
    #[test]
    fn a_dead_or_idless_marker_cause_falls_back_without_panicking() {
        std::thread::spawn(|| {
            install_cause_test_host_operations();
            thaw_json_set_js_engine(1);
            let outer = cause_test_error("outer", CAUSE_TEST_OUTER);
            for handle in [4, 5] {
                cause_test_set_prop(
                    outer,
                    "\u{2}cause",
                    &format!(r#"{{"__thaw_tjs_handle__":{handle}}}"#),
                );
                let text = cause_test_console_inspect(outer);
                assert!(text.starts_with(CAUSE_TEST_OUTER), "{text}");
                assert!(text.contains("[cause]: "), "{text}");
            }
            thaw_json_set_js_engine(0);
        })
        .join()
        .unwrap();
    }

    // A thaw-js Error lease (handle 3) nested in a value prints like the native Error (Node 22: `[Error: boom] { code: 'C' }`).
    #[test]
    fn a_thaw_js_error_lease_prints_like_the_native_error_it_stands_for() {
        std::thread::spawn(|| {
            install_cause_test_host_operations();
            thaw_json_set_js_engine(1);
            let inner = cause_test_error("boom", "Error: boom");
            cause_test_set_prop(inner, "code", "\"C\"");
            CAUSE_TEST_ID.with(|id| id.set(inner as usize));
            let lease = Value::Host(Rc::new(HostLease {
                handle: 3,
                release: factory_test_release,
                error_frame: Default::default(),
            }));
            let text = crate::inspect::inspect(
                &inspect_node(&lease, &mut Vec::new()),
                &crate::inspect::InspectOptions::default(),
            );
            assert_eq!(text, "[Error: boom] { code: 'C' }");
            thaw_json_set_js_engine(0);
        })
        .join()
        .unwrap();
    }

    #[test]
    fn json_copies_of_errors_compare_by_identity_not_text() {
        let copy = |id: usize| format!("\u{1}Error\u{1}\u{1e}E1:1:-:a\u{5}{{\"\\u0000id\":{id}}}");
        let (first, same, other) = (copy(4096), copy(4096), copy(8192));
        assert_eq!(error_id(first.as_bytes()), Some(4096));
        assert!(json_strings_same(first.as_bytes(), same.as_bytes()));
        assert!(!json_strings_same(first.as_bytes(), other.as_bytes()));
        // Without an identity the text decides, like any string.
        assert!(json_strings_same(b"plain", b"plain"));
        assert!(!json_strings_same(first.as_bytes(), b"plain"));
        assert_eq!(error_id(b"\x01Error\x01\x1eE1:1:-:a"), None);
    }

    #[test]
    fn error_canonical_pointer_maps_a_copy_to_the_original_and_keeps_others() {
        let (original, copy, other) = (0x1000_usize, 0x2000_usize, 0x3000_usize);
        NATIVE_ERROR_TEXT_IDENTITY.with(|table| table.borrow_mut().insert(copy, original));
        assert_eq!(thaw_error_canonical_pointer(copy as *const u8), original);
        assert_eq!(
            thaw_error_canonical_pointer(original as *const u8),
            original
        );
        assert_eq!(thaw_error_canonical_pointer(other as *const u8), other);
        assert_eq!(
            unsafe { thaw_str_pointer_same(copy as *const u8, original as *const u8) },
            1
        );
        assert_eq!(
            unsafe { thaw_str_pointer_same(copy as *const u8, other as *const u8) },
            0
        );
        NATIVE_ERROR_TEXT_IDENTITY.with(|table| table.borrow_mut().clear());
    }

    thread_local! {
        static FACTORY_CREATE_TEXTS: std::cell::RefCell<Vec<String>> = const { std::cell::RefCell::new(Vec::new()) };
        static FACTORY_LOOKUPS: std::cell::RefCell<Vec<usize>> = const { std::cell::RefCell::new(Vec::new()) };
        static FACTORY_HANDLES: std::cell::RefCell<std::collections::HashMap<usize, u64>> =
            std::cell::RefCell::new(std::collections::HashMap::new());
        static AS_STRING_OWNER_HEX: std::cell::RefCell<String> = const { std::cell::RefCell::new(String::new()) };
    }

    extern "C" fn factory_test_create(text: *const c_char) -> HostHandleResult {
        let text = unsafe { CStr::from_ptr(text) }
            .to_string_lossy()
            .into_owned();
        FACTORY_CREATE_TEXTS.with(|texts| texts.borrow_mut().push(text));
        HostHandleResult {
            value: 77,
            error: std::ptr::null(),
        }
    }

    extern "C" fn factory_test_lookup(
        pointer: *const c_void,
        _: *const c_char,
    ) -> HostHandleResult {
        FACTORY_LOOKUPS.with(|seen| seen.borrow_mut().push(pointer as usize));
        let value = FACTORY_HANDLES
            .with(|handles| handles.borrow().get(&(pointer as usize)).copied())
            .unwrap_or(0);
        HostHandleResult {
            value,
            error: std::ptr::null(),
        }
    }

    extern "C" fn factory_test_intern(
        pointer: *const c_void,
        _: *const c_char,
        handle: u64,
    ) -> HostHandleResult {
        FACTORY_HANDLES.with(|handles| handles.borrow_mut().insert(pointer as usize, handle));
        HostHandleResult {
            value: handle,
            error: std::ptr::null(),
        }
    }

    extern "C" fn factory_test_retain(_: u64) -> u8 {
        1
    }

    extern "C" fn factory_test_release(_: u64) -> u8 {
        1
    }

    extern "C" fn factory_test_get(_: u64, _: *const c_char) -> HostHandleResult {
        HostHandleResult {
            value: 0,
            error: std::ptr::null(),
        }
    }

    extern "C" fn factory_test_query(_: u64, operation: u8) -> HostTextResult {
        let text = match operation {
            22 => "1".to_string(),
            28 => r#"{"a":1}"#.to_string(),
            21 => AS_STRING_OWNER_HEX.with(|hex| hex.borrow().clone()),
            _ => String::new(),
        };
        HostTextResult {
            value: thaw_arena::owned_string(text),
            error: std::ptr::null(),
        }
    }

    fn install_factory_test_host_operations() {
        HOST_OPERATIONS.with(|slot| {
            slot.set(Some(HostOperations {
                retain: factory_test_retain,
                release: factory_test_release,
                get: factory_test_get,
                query: factory_test_query,
                date_set: unused_typed_scope_date,
                set: unused_typed_scope_set,
                predicate: unused_typed_scope_predicate,
                enumerate: unused_typed_scope_text,
            }))
        });
    }

    #[test]
    fn callback_error_identity_is_the_canonical_pointer_of_a_copied_text() {
        std::thread::spawn(|| {
            thaw_arena::thaw_arena_enable_tracing();
            let framed = thaw_arena::error_wire::encode_tagged(b"Error", b"boom", None)
                .expect("valid error frame");
            let original = thaw_arena::arena_string(&framed);
            let copy = thaw_arena::arena_string(&framed);
            NATIVE_ERROR_TEXT_IDENTITY
                .with(|table| table.borrow_mut().insert(copy as usize, original as usize));
            for (text, expected) in [(copy, original as usize), (original, original as usize)] {
                let result = unsafe {
                    thaw_json_callback_error_tuple(
                        text,
                        4,
                        0.0,
                        0,
                        0,
                        std::ptr::null(),
                        std::ptr::null(),
                        text,
                        std::ptr::null(),
                    )
                };
                let token = unsafe { thaw_exception_native_token(result) };
                let packet = thaw_arena::exception::packet(token).unwrap();
                assert_eq!(packet.native_error_identity, expected);
                let copied = packet.native_text as *const u8;
                assert_eq!(thaw_error_canonical_pointer(copied), original as usize);
                // Freeing the packet frees the copy: its address no longer names that Error.
                drop(packet);
                unsafe { thaw_arena::destroy_string(result) };
                assert_eq!(thaw_error_canonical_pointer(copied), copied as usize);
            }
        })
        .join()
        .unwrap();
    }

    #[test]
    fn error_factory_is_called_with_the_canonical_pointer_and_its_props() {
        std::thread::spawn(|| {
            unsafe extern "C" {
                fn thaw_error_set_prop(
                    error: *const c_char,
                    key: *const c_char,
                    json: *const c_char,
                ) -> bool;
            }
            thaw_arena::thaw_arena_enable_tracing();
            install_factory_test_host_operations();
            thaw_json_register_error_factory(
                factory_test_create,
                factory_test_lookup,
                factory_test_intern,
            );
            let framed = thaw_arena::error_wire::encode_tagged(b"Error", b"boom", None)
                .expect("valid error frame");
            let canonical = thaw_arena::arena_string(&framed);
            let (key, json) = (CString::new("a").unwrap(), CString::new("1").unwrap());
            assert!(unsafe { thaw_error_set_prop(canonical, key.as_ptr(), json.as_ptr()) });
            let (first, second) = (
                thaw_arena::arena_string(&framed),
                thaw_arena::arena_string(&framed),
            );
            NATIVE_ERROR_TEXT_IDENTITY.with(|table| {
                let mut table = table.borrow_mut();
                table.insert(first as usize, canonical as usize);
                table.insert(second as usize, canonical as usize);
            });

            let value = thaw_json_receiver_string(first);
            assert!(matches!(unsafe { value.as_ref() }, Some(Value::Host(_))));
            let texts = FACTORY_CREATE_TEXTS.with(|texts| texts.borrow().clone());
            assert_eq!(texts.len(), 1, "{texts:?}");
            assert!(
                texts[0].contains(&format!(r#""\u0000id":{}"#, canonical as usize)),
                "{}",
                texts[0]
            );
            assert!(texts[0].contains(r#""a":1"#), "{}", texts[0]);
            assert!(FACTORY_LOOKUPS.with(|seen| {
                seen.borrow()
                    .iter()
                    .all(|&pointer| pointer == canonical as usize)
            }));

            // A second copy of the same Error reuses the first handle: no second create.
            let again = thaw_json_receiver_string(second);
            assert!(matches!(unsafe { again.as_ref() }, Some(Value::Host(_))));
            assert_eq!(FACTORY_CREATE_TEXTS.with(|texts| texts.borrow().len()), 1);
        })
        .join()
        .unwrap();
    }

    #[test]
    fn caught_error_lease_widens_to_a_string_carrying_its_canonical_identity() {
        std::thread::spawn(|| {
            install_factory_test_host_operations();
            let owner = 0x7f00_0040_usize;
            AS_STRING_OWNER_HEX.with(|hex| *hex.borrow_mut() = format!("{owner:x}"));
            let lease = leak(Value::Host(Rc::new(HostLease {
                handle: 5,
                release: factory_test_release,
                error_frame: Default::default(),
            })));
            // Without the Error factory (no JS engine) the text stays as it was.
            let unfactored = thaw_json_as_string_value(lease);
            let unfactored = unsafe { CStr::from_ptr(unfactored) }
                .to_str()
                .unwrap()
                .to_owned();
            assert!(!unfactored.contains("\\u0000id"), "{unfactored}");
            thaw_json_register_error_factory(
                factory_test_create,
                factory_test_lookup,
                factory_test_intern,
            );
            let text = thaw_json_as_string_value(lease);
            assert!(!text.is_null());
            assert_eq!(thaw_error_canonical_pointer(text as *const u8), owner);
            let framed = unsafe { CStr::from_ptr(text) }.to_str().unwrap().to_owned();
            assert!(framed.contains(r#""a":1"#), "{framed}");
            assert!(
                framed.contains(&format!(r#""\u0000id":{owner}"#)),
                "{framed}"
            );

            // No owner pointer from the host: the text carries no identity.
            AS_STRING_OWNER_HEX.with(|hex| hex.borrow_mut().clear());
            let plain = thaw_json_as_string_value(lease);
            let plain = unsafe { CStr::from_ptr(plain) }
                .to_str()
                .unwrap()
                .to_owned();
            assert!(!plain.contains("\\u0000id"), "{plain}");
        })
        .join()
        .unwrap();
    }

    // Lease 5 is a plain Error, 6 a TypeError, 7 an Error with own props, 9 not an Error.
    // Their `name` strings are handles 33 (\"Error\") and 34 (\"TypeError\").
    extern "C" fn pr2_test_get(handle: u64, key: *const c_char) -> HostHandleResult {
        let key = unsafe { CStr::from_ptr(key) }.to_str().unwrap().to_owned();
        let value = match (handle, key.as_str()) {
            (5 | 7, "\"name\"") => 33,
            (6, "\"name\"") => 34,
            _ => 0,
        };
        HostHandleResult {
            value,
            error: std::ptr::null(),
        }
    }

    extern "C" fn pr2_test_query(handle: u64, operation: u8) -> HostTextResult {
        let text = match (handle, operation) {
            (33 | 34, 0) => "string",
            (33, 3) => "\"Error\"",
            (34, 3) => "\"TypeError\"",
            (5..=7, 22) => "1",
            (9, 22) => "0",
            (7, 28) => r#"{"code":"E1"}"#,
            (7, 8) => r#"{"__thaw_tjs_handle__":7}"#,
            _ => "",
        };
        HostTextResult {
            value: thaw_arena::owned_string(text),
            error: std::ptr::null(),
        }
    }

    fn install_pr2_host_operations() {
        HOST_OPERATIONS.with(|slot| {
            slot.set(Some(HostOperations {
                retain: factory_test_retain,
                release: factory_test_release,
                get: pr2_test_get,
                query: pr2_test_query,
                date_set: unused_typed_scope_date,
                set: unused_typed_scope_set,
                predicate: unused_typed_scope_predicate,
                enumerate: unused_typed_scope_text,
            }))
        });
    }

    thread_local! {
        static RETAIN_CALLS: std::cell::Cell<u64> = const { std::cell::Cell::new(0) };
    }

    extern "C" fn counting_retain(_: u64) -> u8 {
        RETAIN_CALLS.with(|calls| calls.set(calls.get() + 1));
        1
    }

    fn install_counting_host_operations() {
        HOST_OPERATIONS.with(|slot| {
            slot.set(Some(HostOperations {
                retain: counting_retain,
                release: factory_test_release,
                get: pr2_test_get,
                query: pr2_test_query,
                date_set: unused_typed_scope_date,
                set: unused_typed_scope_set,
                predicate: unused_typed_scope_predicate,
                enumerate: unused_typed_scope_text,
            }))
        });
    }

    #[test]
    fn a_host_cause_stored_on_an_error_reads_back_as_the_same_live_handle() {
        std::thread::spawn(|| {
            unsafe extern "C" {
                fn thaw_error_frame(name: *const c_char, message: *const c_char) -> *const c_char;
            }
            install_counting_host_operations();
            thaw_json_set_js_engine(1);
            let error = unsafe { thaw_error_frame(c"Error".as_ptr(), c"outer".as_ptr()) };
            let cause = Value::Host(Rc::new(HostLease {
                handle: 3,
                release: factory_test_release,
                error_frame: Default::default(),
            }));
            set_error_prop(error, b"cause", &cause);
            assert_eq!(RETAIN_CALLS.with(Cell::get), 1);
            let read = error_prop_value(error, b"cause");
            assert!(matches!(&read, Value::Host(lease) if lease.handle == 3));
            assert_eq!(RETAIN_CALLS.with(Cell::get), 2);

            // A plain (non-host) prop keeps its value and takes no reference.
            set_error_prop(error, b"plain", &Value::String("x".into()));
            assert!(
                matches!(error_prop_value(error, b"plain"), Value::String(text) if text == "x".into())
            );
            assert_eq!(RETAIN_CALLS.with(Cell::get), 2);
            thaw_json_set_js_engine(0);
        })
        .join()
        .unwrap();
    }

    // The constructor's `cause` option stores a live handle through the value entry: the error
    // retains it, and the read-back parses the stored marker into the same live handle.
    #[test]
    fn a_host_cause_set_through_the_value_entry_reads_back_as_a_live_handle() {
        std::thread::spawn(|| {
            unsafe extern "C" {
                fn thaw_error_frame(name: *const c_char, message: *const c_char) -> *const c_char;
            }
            install_counting_host_operations();
            thaw_json_set_js_engine(1);
            let error = unsafe { thaw_error_frame(c"Error".as_ptr(), c"outer".as_ptr()) };
            let mut cause = Value::Host(Rc::new(HostLease {
                handle: 3,
                release: factory_test_release,
                error_frame: Default::default(),
            }));
            assert!(thaw_error_set_prop_value(
                error,
                c"\u{2}cause".as_ptr(),
                &mut cause
            ));
            assert_eq!(RETAIN_CALLS.with(Cell::get), 1);
            let read = unsafe {
                &*thaw_json_parse_error_property(thaw_error_get_prop_json(error, c"cause".as_ptr()))
            };
            assert!(matches!(read, Value::Host(lease) if lease.handle == 3));
            thaw_json_set_js_engine(0);
        })
        .join()
        .unwrap();
    }

    // Gate pin: with no JS engine (engine 0) the value entry stores the encoded text and takes no reference.
    #[test]
    fn error_prop_value_under_the_default_engine_stores_the_encoded_text() {
        std::thread::spawn(|| {
            install_marker_host_operations();
            thaw_json_set_js_engine(0);
            let error = cause_test_error("outer", CAUSE_TEST_OUTER);
            let mut marker = marker_cause_value();
            let expected = unsafe { CStr::from_ptr(thaw_json_encode_public(&mut marker)) }
                .to_bytes()
                .to_vec();
            assert!(thaw_error_set_prop_value(
                error,
                c"\u{2}cause".as_ptr(),
                &mut marker
            ));
            assert_eq!(MARKER_RETAIN_CALLS.with(Cell::get), 0);
            let stored =
                unsafe { CStr::from_ptr(thaw_error_get_prop_json(error, c"cause".as_ptr())) };
            assert_eq!(stored.to_bytes(), expected.as_slice());
            reset_error_prop_retains(false);
        })
        .join()
        .unwrap();
    }

    // With no JS engine (engine 0) a Host value is not a thaw-js handle: it keeps the
    // pre-existing text form, takes no reference, and reads back as before.
    #[test]
    fn a_host_cause_under_the_default_engine_stores_text_without_a_retain() {
        std::thread::spawn(|| {
            unsafe extern "C" {
                fn thaw_error_frame(name: *const c_char, message: *const c_char) -> *const c_char;
            }
            install_counting_host_operations();
            thaw_json_set_js_engine(0);
            let error = unsafe { thaw_error_frame(c"Error".as_ptr(), c"outer".as_ptr()) };
            let cause = Value::Host(Rc::new(HostLease {
                handle: 3,
                release: factory_test_release,
                error_frame: Default::default(),
            }));
            set_error_prop(error, b"cause", &cause);
            assert_eq!(RETAIN_CALLS.with(Cell::get), 0);
            let read = error_prop_value(error, b"cause");
            assert!(!matches!(&read, Value::Host(_)));
            // Pre-change read-back: the Host's text form is empty, so the prop reads as undefined.
            assert_eq!(read.to_string(), napi_undefined_value().to_string());
            assert_eq!(RETAIN_CALLS.with(Cell::get), 0);
            thaw_json_set_js_engine(0);
        })
        .join()
        .unwrap();
    }

    thread_local! {
        static MARKER_RETAIN_CALLS: Cell<u64> = const { Cell::new(0) };
        static MARKER_RELEASE_CALLS: Cell<u64> = const { Cell::new(0) };
    }

    extern "C" fn marker_retain(_: u64) -> u8 {
        MARKER_RETAIN_CALLS.with(|calls| calls.set(calls.get() + 1));
        1
    }

    extern "C" fn marker_release(_: u64) -> u8 {
        MARKER_RELEASE_CALLS.with(|calls| calls.set(calls.get() + 1));
        1
    }

    fn install_marker_host_operations() {
        HOST_OPERATIONS.with(|slot| {
            slot.set(Some(HostOperations {
                retain: marker_retain,
                release: marker_release,
                get: cause_test_get,
                query: cause_test_query,
                date_set: unused_typed_scope_date,
                set: unused_typed_scope_set,
                predicate: unused_typed_scope_predicate,
                enumerate: unused_typed_scope_text,
            }))
        });
    }

    fn marker_cause_value() -> Value {
        JsonParser::new(br#"{"__thaw_tjs_handle__":3}"#)
            .parse()
            .unwrap()
    }

    // thaw-js: a one-key marker object stored as an error prop keeps its handle alive until the
    // error's allocation is reclaimed (only the terminal non-tracing reset releases it here).
    #[test]
    fn a_thaw_js_marker_prop_is_retained_until_its_error_is_reclaimed() {
        std::thread::spawn(|| {
            install_marker_host_operations();
            thaw_json_set_js_engine(1);
            let error = cause_test_error("outer", CAUSE_TEST_OUTER);
            set_error_prop(error, "\u{2}cause".as_bytes(), &marker_cause_value());
            assert_eq!(MARKER_RETAIN_CALLS.with(Cell::get), 1);
            assert_eq!(MARKER_RELEASE_CALLS.with(Cell::get), 0);

            let read = error_prop_value(error, b"cause");
            assert!(matches!(&read, Value::Host(lease) if lease.handle == 3));
            drop(read);
            let released = MARKER_RELEASE_CALLS.with(Cell::get);

            reset_error_prop_retains(true);
            assert_eq!(MARKER_RELEASE_CALLS.with(Cell::get), released);
            reset_error_prop_retains(false);
            assert_eq!(MARKER_RELEASE_CALLS.with(Cell::get), released + 1);
            thaw_json_set_js_engine(0);
        })
        .join()
        .unwrap();
    }

    // Gate pin: with no JS engine (engine 0) a marker prop takes no reference and reads back as text.
    #[test]
    fn a_marker_prop_under_the_default_engine_takes_no_reference() {
        std::thread::spawn(|| {
            install_marker_host_operations();
            thaw_json_set_js_engine(0);
            let error = cause_test_error("outer", CAUSE_TEST_OUTER);
            let marker = marker_cause_value();
            set_error_prop(error, "\u{2}cause".as_bytes(), &marker);
            assert_eq!(MARKER_RETAIN_CALLS.with(Cell::get), 0);
            assert_eq!(
                error_prop_value(error, b"cause").to_string(),
                marker.to_string()
            );
            reset_error_prop_retains(false);
            assert_eq!(MARKER_RELEASE_CALLS.with(Cell::get), 0);
        })
        .join()
        .unwrap();
    }

    #[test]
    fn string_value_keeps_a_framed_error_a_string_when_the_error_factory_is_registered() {
        std::thread::spawn(|| {
            thaw_arena::thaw_arena_enable_tracing();
            install_pr2_host_operations();
            thaw_json_register_error_factory(
                factory_test_create,
                factory_test_lookup,
                factory_test_intern,
            );
            let framed = thaw_arena::error_wire::encode_tagged(b"Error", b"boom", None)
                .expect("valid error frame");
            let canonical = thaw_arena::arena_string(&framed);
            let first = thaw_arena::arena_string(&framed);
            NATIVE_ERROR_TEXT_IDENTITY.with(|table| {
                table
                    .borrow_mut()
                    .insert(first as usize, canonical as usize);
            });
            let value = string_value(first);
            assert!(matches!(value, Value::String(_)));
            assert!(error_ref(&value).is_some());
        })
        .join()
        .unwrap();
    }

    #[test]
    fn host_error_lease_instanceof_follows_its_class_only_with_the_error_factory() {
        std::thread::spawn(|| {
            install_pr2_host_operations();
            let lease = |handle: u64| {
                leak(Value::Host(Rc::new(HostLease {
                    handle,
                    release: factory_test_release,
                    error_frame: Default::default(),
                })))
            };
            let (error, type_error, plain) = (lease(5), lease(6), lease(9));
            let class = |name: &str| CString::new(name).unwrap();
            // Without the factory the lease is not authenticated as an Error.
            assert_eq!(
                thaw_json_is_error_instance(error, class("Error").as_ptr()),
                0
            );

            thaw_json_register_error_factory(
                factory_test_create,
                factory_test_lookup,
                factory_test_intern,
            );
            assert_eq!(
                thaw_json_is_error_instance(error, class("Error").as_ptr()),
                1
            );
            assert_eq!(
                thaw_json_is_error_instance(error, class("TypeError").as_ptr()),
                0
            );
            assert_eq!(
                thaw_json_is_error_instance(type_error, class("TypeError").as_ptr()),
                1
            );
            assert_eq!(
                thaw_json_is_error_instance(type_error, class("Error").as_ptr()),
                1
            );
            assert_eq!(
                thaw_json_is_error_instance(plain, class("Error").as_ptr()),
                0
            );
        })
        .join()
        .unwrap();
    }

    #[test]
    fn stringify_of_a_root_host_error_lease_uses_its_own_properties_with_the_error_factory() {
        std::thread::spawn(|| {
            install_pr2_host_operations();
            let root = leak(Value::Host(Rc::new(HostLease {
                handle: 7,
                release: factory_test_release,
                error_frame: Default::default(),
            })));
            let text =
                |ptr: *const c_char| unsafe { CStr::from_ptr(ptr) }.to_str().unwrap().to_owned();
            // Without the factory the host's handle marker is kept (no JS engine).
            assert!(text(thaw_json_stringify_public(root)).contains("__thaw_tjs_handle__"));

            thaw_json_register_error_factory(
                factory_test_create,
                factory_test_lookup,
                factory_test_intern,
            );
            let out = text(thaw_json_stringify_public(root));
            assert_eq!(out, r#"{"code":"E1"}"#);
            // Storing a lease (the encode path) still writes the handle marker.
            assert!(text(thaw_json_encode_public(root)).contains("__thaw_tjs_handle__"));
        })
        .join()
        .unwrap();
    }

    use super::*;

    extern "C" fn raw_receiver_test_retain(handle: u64) -> u8 {
        u8::from(handle != 198)
    }

    extern "C" fn raw_receiver_test_get(_: u64, _: *const c_char) -> HostHandleResult {
        HostHandleResult {
            value: 0,
            error: std::ptr::null(),
        }
    }

    extern "C" fn raw_receiver_test_release(handle: u64) -> u8 {
        HOST_RELEASES.with(|count| count.set(count.get() + 1));
        assert!(handle >= 100);
        1
    }

    extern "C" fn raw_receiver_cleanup_error_release(handle: u64) -> u8 {
        HOST_RELEASES.with(|count| count.set(count.get() + 1));
        HOST_ERROR.with(|error| *error.borrow_mut() = Some("release cleanup error".into()));
        assert!(handle >= 100);
        1
    }

    extern "C" fn raw_receiver_test_query(handle: u64, operation: u8) -> HostTextResult {
        if handle == 199 && operation == 5 {
            return HostTextResult {
                value: std::ptr::null(),
                error: thaw_arena::owned_string(b"receiver query failed"),
            };
        }
        let value: &[u8] = match (handle, operation) {
            (100, 0) => b"undefined",
            (100, 5) => b"1",
            (101, 0) => b"object",
            (101, 5) => b"0",
            (101, 6) => b"1",
            (102, 0) => b"boolean",
            (102, 5 | 6) => b"0",
            (103, 0) => b"bigint",
            (103, 5 | 6) => b"0",
            (104, 0) => b"object",
            (104, 5 | 6) => b"0",
            (105, 0) => b"undefined",
            (105, 5) => b"1",
            (106, 0) => b"object",
            (106, 5) => b"0",
            (106, 6) => b"1",
            (199, 0) => b"object",
            (199, 6) => b"0",
            _ => panic!("unexpected receiver query {handle}/{operation}"),
        };
        HostTextResult {
            value: thaw_arena::owned_string(value),
            error: std::ptr::null(),
        }
    }

    fn install_raw_receiver_test_host_operations() {
        HOST_OPERATIONS.with(|slot| {
            slot.set(Some(HostOperations {
                retain: raw_receiver_test_retain,
                release: raw_receiver_test_release,
                get: raw_receiver_test_get,
                query: raw_receiver_test_query,
                date_set: unused_typed_scope_date,
                set: unused_typed_scope_set,
                predicate: unused_typed_scope_predicate,
                enumerate: unused_typed_scope_text,
            }));
        });
    }

    #[test]
    fn raw_receiver_payload_preserves_native_words_without_host_operations() {
        std::thread::spawn(|| {
            HOST_OPERATIONS.with(|slot| slot.set(None));
            for kind in [0, 1, 2, 3, 4, 5, 6, 9] {
                let payload = unsafe { thaw_non_arrow_receiver_new(kind, 0x1234) };
                assert!(!payload.is_null());
                assert_eq!(unsafe { *payload }, kind as u64);
                assert_eq!(
                    unsafe { *payload.add(1) },
                    if kind < 2 { 0 } else { 0x1234 }
                );
                assert_eq!(unsafe { *payload.add(2) }, 0);
            }
            let invalid = unsafe { thaw_non_arrow_receiver_new(10, 0) };
            assert!(invalid.is_null());
            assert!(HOST_ERROR.with(|error| error.borrow().is_some()));
            HOST_ERROR.with(|error| error.borrow_mut().take());
        })
        .join()
        .unwrap();
    }

    #[test]
    fn raw_receiver_payload_owns_a_shared_json_box_after_source_destruction() {
        std::thread::spawn(|| {
            thaw_arena::thaw_arena_enable_tracing();
            let source = leak(Value::shared_object(Fields::new()));
            let payload = unsafe { thaw_non_arrow_receiver_new(7, source as u64) };
            assert!(!payload.is_null());
            let owned = unsafe { *payload.add(1) as *mut Value };
            assert_ne!(owned, source);
            let (Value::Object(source_object), Value::Object(owned_object)) =
                (unsafe { &*source }, unsafe { &*owned })
            else {
                panic!("JSON receiver should remain an object");
            };
            assert!(Rc::ptr_eq(source_object, owned_object));
            unsafe { thaw_json_destroy(source) };
            assert!(matches!(unsafe { &*owned }, Value::Object(_)));
            assert_eq!(unsafe { *payload.add(2) }, 0);
            thaw_arena::thaw_arena_reset();
            assert!(arena_owned_json_root_token(owned).is_none());
        })
        .join()
        .unwrap();
    }

    #[test]
    fn raw_receiver_payload_canonicalizes_boxed_nullish_values() {
        for (source_value, expected_kind) in [(Value::Null, 1), (napi_undefined_value(), 0)] {
            let source = leak(source_value);
            let payload = unsafe { thaw_non_arrow_receiver_new(7, source as u64) };
            assert!(!payload.is_null());
            assert_eq!(unsafe { *payload }, expected_kind);
            assert_eq!(unsafe { *payload.add(1) }, 0);
            assert_eq!(unsafe { *payload.add(2) }, 0);
            unsafe { thaw_json_destroy(source) };
        }
    }

    #[test]
    fn raw_receiver_payload_propagates_host_query_failure_for_json_values() {
        std::thread::spawn(|| {
            HOST_RELEASES.with(|count| count.set(0));
            HOST_ERROR.with(|error| error.borrow_mut().take());
            install_raw_receiver_test_host_operations();
            let source = leak(Value::Host(Rc::new(HostLease {
                handle: 199,
                release: raw_receiver_test_release,
                error_frame: Default::default(),
            })));
            let payload = unsafe { thaw_non_arrow_receiver_new(7, source as u64) };
            let correctly_failed = payload.is_null();
            if !payload.is_null() {
                unsafe { thaw_json_destroy(*payload.add(1) as *mut Value) };
            }
            unsafe { thaw_json_destroy(source) };
            assert_eq!(HOST_RELEASES.with(Cell::get), 1);
            assert_eq!(
                HOST_ERROR.with(|error| error.borrow_mut().take()),
                Some("receiver query failed".into())
            );
            HOST_OPERATIONS.with(|slot| slot.set(None));
            assert!(
                correctly_failed,
                "a failed nullish query must reject the payload"
            );
        })
        .join()
        .unwrap();
    }

    #[test]
    fn raw_receiver_payload_cleanup_preserves_query_errors_and_discards_cleanup_errors() {
        std::thread::spawn(|| {
            HOST_RELEASES.with(|count| count.set(0));
            HOST_ERROR.with(|error| error.borrow_mut().take());
            install_raw_receiver_test_host_operations();
            HOST_OPERATIONS.with(|slot| {
                let mut ops = slot.get().unwrap();
                ops.release = raw_receiver_cleanup_error_release;
                slot.set(Some(ops));
            });

            let undefined = unsafe { thaw_non_arrow_receiver_new(8, 105) };
            assert!(!undefined.is_null());
            assert_eq!(unsafe { *undefined }, 0);
            assert!(HOST_ERROR.with(|error| error.borrow().is_none()));

            let null = unsafe { thaw_non_arrow_receiver_new(8, 106) };
            assert!(!null.is_null());
            assert_eq!(unsafe { *null }, 1);
            assert!(HOST_ERROR.with(|error| error.borrow().is_none()));

            let failed = unsafe { thaw_non_arrow_receiver_new(8, 199) };
            assert!(failed.is_null());
            assert_eq!(
                HOST_ERROR.with(|error| error.borrow().clone()),
                Some("receiver query failed".into())
            );
            assert_eq!(HOST_RELEASES.with(Cell::get), 3);
            HOST_OPERATIONS.with(|slot| slot.set(None));
        })
        .join()
        .unwrap();
    }

    #[test]
    fn raw_receiver_payload_retains_any_host_kind_until_its_arena_root_dies() {
        std::thread::spawn(|| {
            HOST_RELEASES.with(|count| count.set(0));
            HOST_ERROR.with(|error| error.borrow_mut().take());
            install_raw_receiver_test_host_operations();
            thaw_arena::thaw_arena_enable_tracing();
            for handle in [102, 103, 104] {
                let payload = unsafe { thaw_non_arrow_receiver_new(8, handle) };
                assert!(!payload.is_null());
                assert_eq!(unsafe { *payload }, 8);
                assert_eq!(unsafe { *payload.add(1) }, handle);
                let owner = unsafe { *payload.add(2) as *mut Value };
                assert!(matches!(unsafe { &*owner }, Value::Host(_)));
                let cell = thaw_arena::thaw_arena_alloc(24, 8);
                assert!(!cell.is_null());
                unsafe { (cell as *mut u64).copy_from_nonoverlapping(payload, 3) };
                let root = thaw_arena::ArenaRoot::new(cell as usize);
                thaw_arena::thaw_arena_reset();
                assert!(matches!(unsafe { &*owner }, Value::Host(_)));
                drop(root);
                thaw_arena::thaw_arena_reset();
                assert!(arena_owned_json_root_token(owner).is_none());
            }
            HOST_RELEASES.with(|count| assert_eq!(count.get(), 3));
            HOST_OPERATIONS.with(|slot| slot.set(None));
        })
        .join()
        .unwrap();
    }

    #[test]
    fn raw_receiver_payload_normalizes_host_nullish_and_releases_partial_leases() {
        std::thread::spawn(|| {
            HOST_RELEASES.with(|count| count.set(0));
            HOST_ERROR.with(|error| error.borrow_mut().take());
            install_raw_receiver_test_host_operations();
            let undefined = unsafe { thaw_non_arrow_receiver_new(8, 100) };
            assert!(!undefined.is_null());
            assert_eq!(unsafe { *undefined }, 0);
            assert_eq!(unsafe { *undefined.add(1) }, 0);
            assert_eq!(unsafe { *undefined.add(2) }, 0);
            let null = unsafe { thaw_non_arrow_receiver_new(8, 101) };
            assert!(!null.is_null());
            assert_eq!(unsafe { *null }, 1);
            assert_eq!(unsafe { *null.add(1) }, 0);
            assert_eq!(unsafe { *null.add(2) }, 0);
            assert_eq!(HOST_RELEASES.with(Cell::get), 2);
            let failed = unsafe { thaw_non_arrow_receiver_new(8, 199) };
            assert!(failed.is_null());
            assert_eq!(HOST_RELEASES.with(Cell::get), 3);
            assert_eq!(
                HOST_ERROR.with(|error| error.borrow_mut().take()),
                Some("receiver query failed".into())
            );
            assert!(unsafe { thaw_non_arrow_receiver_new(8, 198) }.is_null());
            assert_eq!(HOST_RELEASES.with(Cell::get), 3);
            assert!(unsafe { thaw_non_arrow_receiver_new(8, 0) }.is_null());
            assert!(unsafe { thaw_non_arrow_receiver_new(7, 0) }.is_null());
            HOST_OPERATIONS.with(|slot| slot.set(None));
        })
        .join()
        .unwrap();
    }

    #[test]
    fn framed_error_receiver_keeps_native_only_json_fallback() {
        let text = thaw_arena::owned_string(b"\x01TypeError\x01native failure");
        let value = thaw_json_receiver_string(text);
        assert!(!value.is_null());
        let Value::Object(fields) = (unsafe { &*value }) else {
            panic!("native-only framed Error should remain a plain JSON object");
        };
        let fields = shared_object_ref(fields);
        assert_eq!(
            fields.get(b"name".as_slice()).and_then(|v| v.as_str()),
            Some("TypeError")
        );
        assert_eq!(
            fields.get(b"message".as_slice()).and_then(|v| v.as_str()),
            Some("native failure")
        );
        unsafe {
            thaw_json_destroy(value);
            thaw_arena::destroy_string(text);
        }
    }

    #[test]
    fn a_framed_looking_copy_of_a_json_string_reaches_thaw_js_as_a_string_token() {
        std::thread::spawn(|| {
            thaw_json_set_js_engine(1);
            let source = Value::String(("\u{1}Error\u{1}boom".to_string()).into());
            let copy = thaw_json_as_string(&source as *const Value as *mut Value);
            let value = thaw_json_receiver_string(copy);
            let Value::Object(fields) = (unsafe { &*value }) else {
                panic!("a plain framed-looking string must cross behind a token");
            };
            assert_eq!(
                shared_object_ref(fields)
                    .get(b"__thaw_tjs_str__".as_slice())
                    .and_then(|v| v.as_str()),
                Some("\u{1}Error\u{1}boom")
            );
            // a string no JS string produced is still the native Error it is taken for
            let native = thaw_arena::owned_string(b"\x01TypeError\x01native failure");
            let value = thaw_json_receiver_string(native);
            let Value::Object(fields) = (unsafe { &*value }) else {
                panic!("native framed Error expected");
            };
            assert!(shared_object_ref(fields).contains_key(b"name".as_slice()));
        })
        .join()
        .unwrap();
    }

    #[test]
    fn revive_framed_errors_reaches_nested_object_values() {
        let framed = Value::String(("\u{1}TypeError\u{1}native failure".to_string()).into());
        let fields = Fields::from([
            (b"error".to_vec(), framed),
            (b"status".to_vec(), Value::Null),
        ]);
        let revived = revive_framed_errors(Value::shared_object(fields));
        let Value::Object(fields) = &revived else {
            panic!("object should stay an object");
        };
        let fields = shared_object_ref(fields);
        let Some(Value::Object(error)) = fields.get(b"error".as_slice()).map(|v| &**v) else {
            panic!("nested framed Error should become an object");
        };
        let error = shared_object_ref(error);
        assert_eq!(
            error.get(b"name".as_slice()).and_then(|v| v.as_str()),
            Some("TypeError")
        );
        assert_eq!(
            error.get(b"message".as_slice()).and_then(|v| v.as_str()),
            Some("native failure")
        );
        assert!(matches!(
            fields.get(b"status".as_slice()).map(|v| &**v),
            Some(Value::Null)
        ));
    }

    #[test]
    fn revive_framed_errors_turns_a_tjs_date_marker_into_a_date() {
        let marker =
            |ms: Value| Value::shared_object(Fields::from([(b"__thaw_tjs_date__".to_vec(), ms)]));
        let root = Value::shared_object(Fields::from([
            (b"d".to_vec(), marker(number_value(86400000.0))),
            (
                b"n".to_vec(),
                marker(Value::String(("NaN".to_string()).into())),
            ),
            (
                b"a".to_vec(),
                Value::shared_array(vec![(marker(number_value(0.0))).into()]),
            ),
        ]));
        let revived = revive_framed_errors(root);
        let fields = revived.as_object().expect("root stays an object");
        let date = fields.get(b"d".as_slice()).expect("d is present");
        assert_eq!(thaw_json_is_date_shape(&**date as *const Value), 1);
        assert_eq!(
            thaw_json_date_timestamp(&**date as *const Value),
            86400000.0
        );
        let invalid = fields.get(b"n".as_slice()).expect("n is present");
        assert_eq!(thaw_json_is_date_shape(&**invalid as *const Value), 1);
        assert!(thaw_json_date_timestamp(&**invalid as *const Value).is_nan());
        let items = fields
            .get(b"a".as_slice())
            .and_then(|v| v.as_array())
            .expect("a is an array");
        assert_eq!(thaw_json_is_date_shape(&*items[0] as *const Value), 1);
    }

    #[test]
    fn revive_framed_errors_keeps_an_object_with_extra_keys_next_to_the_tjs_date_key_plain() {
        let fields = Fields::from([
            (b"__thaw_tjs_date__".to_vec(), number_value(1.0)),
            (b"x".to_vec(), number_value(2.0)),
        ]);
        let revived = revive_framed_errors(Value::shared_object(fields));
        assert_eq!(thaw_json_is_date_shape(&revived as *const Value), 0);
        assert!(revived
            .as_object()
            .is_some_and(|fields| fields.contains_key(b"__thaw_tjs_date__".as_slice())));
    }

    #[test]
    fn revive_framed_errors_shares_one_date_between_markers_with_the_same_id() {
        let marker = |ms: f64, id: f64| {
            Value::shared_object(Fields::from([
                (b"__thaw_tjs_date__".to_vec(), number_value(ms)),
                (b"__thaw_tjs_id__".to_vec(), number_value(id)),
            ]))
        };
        let revived = revive_framed_errors(Value::shared_array(vec![
            (marker(1234.0, 1.0)).into(),
            (marker(1234.0, 1.0)).into(),
            (marker(1234.0, 2.0)).into(),
        ]));
        let items = revived.as_array().expect("root stays an array");
        assert_eq!(thaw_json_is_date_shape(&*items[0] as *const Value), 1);
        assert_eq!(thaw_json_date_timestamp(&*items[2] as *const Value), 1234.0);
        assert_eq!(
            object_identity_key(&items[0]),
            object_identity_key(&items[1])
        );
        assert_ne!(
            object_identity_key(&items[1]),
            object_identity_key(&items[2])
        );
        // ids are per top-level revive: the same id in another result is another Date
        let again = revive_framed_errors(marker(1234.0, 1.0));
        assert_ne!(object_identity_key(&again), object_identity_key(&items[0]));
    }

    #[test]
    fn revive_framed_errors_keeps_one_key_date_markers_distinct() {
        let marker = || {
            Value::shared_object(Fields::from([(
                b"__thaw_tjs_date__".to_vec(),
                number_value(1234.0),
            )]))
        };
        let revived = revive_framed_errors(Value::shared_array(vec![
            (marker()).into(),
            (marker()).into(),
        ]));
        let items = revived.as_array().expect("root stays an array");
        assert_ne!(
            object_identity_key(&items[0]),
            object_identity_key(&items[1])
        );
    }

    #[test]
    fn add_error_suffix_keeps_bag_key_order_before_code() {
        let keys = |suffix: &[u8]| {
            let mut fields = Fields::new();
            add_error_suffix_properties(&mut fields, suffix, false);
            fields
                .keys()
                .map(|key| String::from_utf8_lossy(key).into_owned())
                .collect::<Vec<_>>()
        };
        let bag = b"\x03ENOENT\x05{\"errno\":-2,\"code\":\"ENOENT\",\"syscall\":\"s\"}";
        assert_eq!(keys(bag), ["errno", "code", "syscall"]);
        // Without a bag `code` must still be present.
        assert_eq!(keys(b"\x03X"), ["code"]);
    }

    #[test]
    fn brand_handle_placeholder_revives_only_framed_error_strings() {
        let parse = |json: &str| {
            let json = CString::new(json).unwrap();
            thaw_json_parse(json.as_ptr())
        };
        let field = |value: *mut Value, key: &str| {
            let key = CString::new(key).unwrap();
            let out = thaw_json_get(value, key.as_ptr());
            let text = unsafe { out.as_ref() }
                .and_then(|v| v.as_str())
                .map(str::to_string);
            unsafe { thaw_json_destroy(out) };
            text
        };

        let framed = parse(r#""\u0001Error\u0001bad\u0003Z_DATA_ERROR""#);
        let revived = thaw_json_brand_handle_placeholder(framed);
        assert_eq!(field(revived, "name").as_deref(), Some("Error"));
        assert_eq!(field(revived, "message").as_deref(), Some("bad"));
        // `code` comes from the factory-built host Error only; without a registered factory the
        // native fallback drops the `\u{3}` segment, so the thaw-js e2e case covers `code`.
        unsafe { thaw_json_destroy(revived) };

        let plain = parse(r#""\u0001x""#);
        let kept = thaw_json_brand_handle_placeholder(plain);
        assert!(
            matches!(unsafe { kept.as_ref() }, Some(Value::String(text)) if text.as_str() == "\u{1}x")
        );
        unsafe { thaw_json_destroy(kept) };

        let object = parse(r#"{"code":"E_OBJ"}"#);
        let kept = thaw_json_brand_handle_placeholder(object);
        assert_eq!(kept, object);
        assert_eq!(field(kept, "code").as_deref(), Some("E_OBJ"));
        unsafe { thaw_json_destroy(kept) };
    }

    unsafe extern "C" {
        fn thaw_map_new() -> *mut u8;
        fn thaw_map_any_set(map: *mut u8, key: *mut u8, value: u64) -> u8;
        fn thaw_map_any_has(map: *const u8, key: *mut u8) -> u8;
        fn thaw_map_any_get_ptr(map: *const u8, key: *mut u8) -> *mut u8;
    }

    #[test]
    fn native_map_word_edges_keep_tracked_json_key_and_value_across_safe_reset() {
        std::thread::spawn(|| {
            HOST_RELEASES.with(|count| count.set(0));
            thaw_arena::thaw_arena_enable_tracing();
            let key = leak(Value::Host(Rc::new(HostLease {
                handle: 920,
                release: count_host_release,
                error_frame: Default::default(),
            })));
            let value = leak(Value::Host(Rc::new(HostLease {
                handle: 921,
                release: count_host_release,
                error_frame: Default::default(),
            })));
            assert_eq!(thaw_json_track_arena_owned_root(key), key);
            assert_eq!(thaw_json_track_arena_owned_root(value), value);
            let map = unsafe { thaw_map_new() };
            assert!(!map.is_null());
            let map_root = thaw_arena::ArenaRoot::new(map as usize);
            assert_eq!(
                unsafe { thaw_map_any_set(map, key.cast(), value as usize as u64) },
                1
            );

            // The native entry storage contains the Json key and value pointer words. The
            // arena traces those through their existing owned-Json root tokens.
            thaw_arena::thaw_arena_reset();
            assert_eq!(unsafe { thaw_map_any_has(map, key.cast()) }, 1);
            assert_eq!(
                unsafe { thaw_map_any_get_ptr(map, key.cast()) },
                value.cast()
            );
            assert!(arena_owned_roots(|roots| roots
                .borrow()
                .contains_key(&(key as usize))));
            assert!(arena_owned_roots(|roots| roots
                .borrow()
                .contains_key(&(value as usize))));
            HOST_RELEASES.with(|count| assert_eq!(count.get(), 0));

            drop(map_root);
            thaw_arena::thaw_arena_reset();
            HOST_RELEASES.with(|count| assert_eq!(count.get(), 2));
            assert!(!arena_owned_roots(|roots| roots
                .borrow()
                .contains_key(&(key as usize))));
            assert!(!arena_owned_roots(|roots| roots
                .borrow()
                .contains_key(&(value as usize))));
        })
        .join()
        .unwrap();
    }

    #[test]
    fn stale_owner_metadata_does_not_clear_reused_allocation_edges() {
        std::thread::spawn(|| {
            thaw_arena::thaw_arena_enable_tracing();
            let owner = thaw_arena::thaw_arena_alloc(2 * std::mem::size_of::<usize>(), 8);
            let owner_root = thaw_arena::ArenaRoot::new(owner as usize);
            let id = thaw_arena::allocation_identity(owner as usize).unwrap();
            let stale = thaw_arena::AllocationId {
                base: id.base,
                serial: id.serial.wrapping_add(1),
            };
            assert!(thaw_arena::replace_allocation_reference(
                id,
                owner as usize,
                0,
                101
            ));
            assert!(thaw_arena::replace_allocation_reference(
                id,
                owner as usize,
                0,
                202
            ));
            assert!(
                !thaw_arena::replace_allocation_reference(stale, owner as usize, 0, 999),
                "stale generations cannot install edges into a reused owner address"
            );
            JSON_BINDING_OWNERS.with(|owners| {
                owners.borrow_mut().insert(
                    JsonBindingOwnerKey::Arena(stale, 0),
                    JsonBindingOwnerEntry {
                        value: 101,
                        root_serial: 1,
                        edge_owner: owner as usize,
                    },
                );
            });
            reset_json_binding_owners(true);
            let edges = thaw_arena::snapshot_native_graph().unwrap().references;
            assert_eq!(
                edges.get(&(owner as usize)).unwrap(),
                &vec![101, 202],
                "stale metadata at a reused address cannot remove either current edge"
            );
            thaw_arena::remove_allocation_reference(id, owner as usize, 101);
            thaw_arena::remove_allocation_reference(id, owner as usize, 202);
            assert!(!thaw_arena::snapshot_native_graph()
                .unwrap()
                .references
                .contains_key(&(owner as usize)));
            drop(owner_root);
            thaw_arena::thaw_arena_reset();
        })
        .join()
        .unwrap();
    }

    #[test]
    fn stale_root_serial_cannot_request_destruction_of_a_pinned_incarnation() {
        std::thread::spawn(|| {
            thaw_arena::thaw_arena_enable_tracing();
            let value = leak(Value::shared_array(vec![(Value::Null).into()]));
            assert_eq!(thaw_json_track_arena_owned_root(value), value);
            let serial = arena_owned_roots(|roots| roots.borrow()[&(value as usize)].2);
            let lease = thaw_json_root_pin(value);
            assert_ne!(lease, 0);
            retire_arena_owned_json_root(value as usize, serial.wrapping_add(1));
            assert_eq!(thaw_json_root_unpin(lease), 1);
            assert!(
                arena_owned_json_root_token(value).is_some(),
                "a stale retirement must not poison the live pinned root"
            );
            unsafe {
                thaw_json_destroy(value);
            }
        })
        .join()
        .unwrap();
    }

    #[test]
    fn null_global_registration_is_terminally_retired_without_any_store() {
        std::thread::spawn(|| {
            thaw_arena::thaw_arena_enable_tracing();
            let mut slot = std::ptr::null_mut::<Value>();
            let address = &mut slot as *mut *mut Value;
            let id = unsafe { thaw_json_register_global_binding(address) };
            assert_ne!(id, 0);
            reset_arena_owned_json_roots(false);
            assert!(slot.is_null());
            assert!(
                !JSON_GLOBAL_BINDINGS.with(|bindings| bindings.borrow().contains_key(&id)),
                "registration alone installs terminal cleanup even before the first store"
            );
            let stale = unsafe { thaw_json_store_global_binding(id, std::ptr::null_mut(), 0) };
            assert!(
                !stale.error.is_null(),
                "inactive IDs fail without dereferencing the slot"
            );
            unsafe {
                thaw_arena::destroy_string(stale.error.cast_mut());
            }
        })
        .join()
        .unwrap();
    }

    #[test]
    fn captured_json_binding_shares_borrows_and_retires_overwrites() {
        std::thread::spawn(|| {
            thaw_arena::thaw_arena_enable_tracing();
            let source = leak(Value::shared_array(vec![(Value::Null).into()]));
            let owner = thaw_arena::thaw_arena_alloc(std::mem::size_of::<*mut Value>(), 8);
            assert!(!owner.is_null());
            let slot = owner.cast::<*mut Value>();
            unsafe {
                slot.write(std::ptr::null_mut());
            }
            let owner_root = thaw_arena::ArenaRoot::new(owner as usize);
            let (owner_key, edge_owner) = json_arena_binding_owner_key(owner, slot).unwrap();

            let first = unsafe { store_json_binding(owner_key, slot, edge_owner, source, 0) };
            let first_value = first.value;
            assert!(!first_value.is_null());
            assert_ne!(
                first_value, source,
                "borrowed assignment acquires an independent Box"
            );
            let Value::Array(source_array) = (unsafe { &*source }) else {
                panic!("array source")
            };
            let Value::Array(stored_array) = (unsafe { &*first_value }) else {
                panic!("array copy")
            };
            assert!(
                Rc::ptr_eq(source_array, stored_array),
                "the shallow share preserves identity"
            );
            let first_token = arena_owned_json_root_token(first_value).unwrap();
            thaw_arena::thaw_arena_reset();
            assert_eq!(
                arena_owned_json_root_token(first_value),
                Some(first_token),
                "captured cell reachability carries the first root across reset"
            );

            let replacement = leak(Value::Number(serde_json::Number::from(42)));
            let second = unsafe { store_json_binding(owner_key, slot, edge_owner, replacement, 1) };
            assert_eq!(
                second.value, replacement,
                "fresh assignment transfers its Box"
            );
            assert_eq!(unsafe { slot.read() }, second.value);
            assert_eq!(thaw_json_root_unpin(first.result_lease), 1);
            assert!(
                arena_owned_json_root_token(first_value).is_none(),
                "overwritten owner is retired once"
            );
            thaw_arena::thaw_arena_reset();
            assert!(arena_owned_json_root_token(second.value).is_some());
            assert_eq!(thaw_json_root_unpin(second.result_lease), 1);

            unsafe {
                thaw_json_destroy(source);
            }
            drop(owner_root);
            thaw_arena::thaw_arena_reset();
            assert!(arena_owned_json_root_token(second.value).is_none());
            assert!(
                !JSON_BINDING_OWNERS.with(|owners| owners.borrow().contains_key(&owner_key)),
                "dead cell identity is pruned before its root is finalized"
            );
        })
        .join()
        .unwrap();
    }

    #[test]
    fn assignment_result_lease_survives_same_cell_release_reentry() {
        std::thread::spawn(|| {
            thaw_arena::thaw_arena_enable_tracing();
            REENTRANT_BINDING_ACTIVE.with(|active| active.set(false));
            let owner = thaw_arena::thaw_arena_alloc(std::mem::size_of::<*mut Value>(), 8);
            assert!(!owner.is_null());
            let slot = owner.cast::<*mut Value>();
            unsafe {
                slot.write(std::ptr::null_mut());
            }
            let owner_root = thaw_arena::ArenaRoot::new(owner as usize);
            let (key, edge_owner) = json_arena_binding_owner_key(owner, slot).unwrap();

            let old = leak(Value::Host(Rc::new(HostLease {
                handle: 73,
                release: release_and_overwrite_same_json_binding,
                error_frame: Default::default(),
            })));
            let old_result = unsafe { store_json_binding(key, slot, edge_owner, old, 1) };
            assert!(old_result.error.is_null());
            assert_eq!(thaw_json_root_unpin(old_result.result_lease), 1);

            let reentrant_source = leak(Value::Number(serde_json::Number::from(9)));
            REENTRANT_BINDING_CELL.with(|cell| {
                cell.set((owner as usize, slot as usize, reentrant_source as usize));
            });
            let outer_source = leak(Value::shared_array(vec![(Value::Null).into()]));
            let outer = unsafe { store_json_binding(key, slot, edge_owner, outer_source, 1) };
            assert!(outer.error.is_null());
            assert_eq!(
                outer.value, outer_source,
                "the assignment result remains the outer RHS"
            );
            let current = unsafe { slot.read() };
            assert_ne!(
                current, outer.value,
                "the release callback replaced the cell reentrantly"
            );
            assert!(
                matches!(unsafe { &*outer.value }, Value::Array(_)),
                "the returned outer value remains live while its result lease is held"
            );
            assert!(
                matches!(unsafe { &*current }, Value::Number(number) if number.as_i64() == Some(9))
            );
            assert!(arena_owned_json_root_token(outer.value).is_some());
            assert_eq!(thaw_json_root_unpin(outer.result_lease), 1);
            assert!(
                arena_owned_json_root_token(outer.value).is_none(),
                "the outer value retires after its full-expression lease ends"
            );

            unsafe {
                thaw_json_destroy(reentrant_source);
            }
            drop(owner_root);
            thaw_arena::thaw_arena_reset();
            assert!(arena_owned_json_root_token(current).is_none());
            REENTRANT_BINDING_CELL.with(|cell| cell.set((0, 0, 0)));
        })
        .join()
        .unwrap();
    }

    #[test]
    fn global_binding_id_is_generation_safe_and_released_before_slot_reuse() {
        std::thread::spawn(|| {
            thaw_arena::thaw_arena_enable_tracing();
            let mut slot = std::ptr::null_mut::<Value>();
            let slot_ptr = &mut slot as *mut *mut Value;
            let first_id = unsafe { thaw_json_register_global_binding(slot_ptr) };
            assert_ne!(first_id, 0);

            let source = leak(Value::shared_array(vec![(Value::Null).into()]));
            let first = unsafe { thaw_json_store_global_binding(first_id, source, 0) };
            assert!(first.error.is_null());
            assert_ne!(first.value, source);
            assert_eq!(slot, first.value);
            assert_eq!(thaw_json_root_unpin(first.result_lease), 1);
            thaw_arena::thaw_arena_reset();
            assert!(
                arena_owned_json_root_token(slot).is_some(),
                "registered global side edges retain the Box and token across reset"
            );

            assert_eq!(unsafe { thaw_json_release_global_binding(first_id) }, 1);
            assert!(slot.is_null());
            assert_eq!(
                unsafe { thaw_json_release_global_binding(first_id) },
                0,
                "release is checked and idempotent for an inactive generation"
            );
            assert!(arena_owned_json_root_token(first.value).is_none());

            let second_id = unsafe { thaw_json_register_global_binding(slot_ptr) };
            assert_ne!(second_id, 0);
            assert_ne!(
                second_id, first_id,
                "a reused slot address receives a new generation ID"
            );
            let stale = unsafe { thaw_json_store_global_binding(first_id, source, 0) };
            assert!(
                !stale.error.is_null(),
                "a stale ID is rejected before slot access"
            );
            assert!(
                thaw_json_take_host_error().is_null(),
                "the store result owns the reported error string"
            );
            unsafe {
                thaw_arena::destroy_string(stale.error.cast_mut());
            }
            assert!(slot.is_null());
            assert_eq!(unsafe { thaw_json_release_global_binding(second_id) }, 1);
            let terminal_id = unsafe { thaw_json_register_global_binding(slot_ptr) };
            assert_ne!(terminal_id, 0);
            reset_arena_owned_json_roots(false);
            assert!(
                slot.is_null(),
                "terminal reset releases active global IDs before root destruction"
            );
            assert_eq!(unsafe { thaw_json_release_global_binding(terminal_id) }, 0);
            unsafe {
                thaw_json_destroy(source);
            }
        })
        .join()
        .unwrap();
    }

    #[test]
    fn global_binding_ids_are_unique_across_runtime_threads() {
        let left = std::thread::spawn(|| {
            let mut slot = std::ptr::null_mut::<Value>();
            let id = unsafe { thaw_json_register_global_binding(&mut slot) };
            assert_ne!(id, 0);
            assert_eq!(unsafe { thaw_json_release_global_binding(id) }, 1);
            id
        });
        let right = std::thread::spawn(|| {
            let mut slot = std::ptr::null_mut::<Value>();
            let id = unsafe { thaw_json_register_global_binding(&mut slot) };
            assert_ne!(id, 0);
            assert_eq!(unsafe { thaw_json_release_global_binding(id) }, 1);
            id
        });
        assert_ne!(left.join().unwrap(), right.join().unwrap());
    }

    #[test]
    fn untracked_json_root_cannot_be_pinned_or_retired() {
        std::thread::spawn(|| {
            thaw_arena::thaw_arena_enable_tracing();
            // This Box is deliberately outside the runtime's tracked-root map.
            // The checked pin operation must reject it without treating its
            // address as ownership authority or scheduling any retirement.
            let untracked = Rc::into_raw(Rc::<Value>::new(Value::Null)).cast_mut();
            assert_eq!(thaw_json_root_pin(untracked), 0);
            assert!(!arena_owned_roots(|roots| roots
                .borrow()
                .contains_key(&(untracked as usize))));
            unsafe {
                drop(Rc::from_raw(untracked));
            }
            thaw_arena::thaw_arena_reset();
        })
        .join()
        .unwrap();
    }

    #[test]
    fn captured_json_binding_self_assignment_keeps_the_same_root_once() {
        std::thread::spawn(|| {
            thaw_arena::thaw_arena_enable_tracing();
            let owner = thaw_arena::thaw_arena_alloc(std::mem::size_of::<*mut Value>(), 8);
            assert!(!owner.is_null());
            let slot = owner.cast::<*mut Value>();
            unsafe {
                slot.write(std::ptr::null_mut());
            }
            let owner_root = thaw_arena::ArenaRoot::new(owner as usize);
            let (key, edge_owner) = json_arena_binding_owner_key(owner, slot).unwrap();
            let initial = leak(Value::shared_array(vec![(Value::Null).into()]));
            let first = unsafe { store_json_binding(key, slot, edge_owner, initial, 1) };
            assert!(first.error.is_null());
            assert_eq!(thaw_json_root_unpin(first.result_lease), 1);

            // The source pointer aliases the cell's currently owned root.
            let same = unsafe { slot.read() };
            let second = unsafe { store_json_binding(key, slot, edge_owner, same, 1) };
            assert!(second.error.is_null());
            assert_eq!(second.value, same);
            assert_eq!(unsafe { slot.read() }, same);
            assert!(
                arena_owned_json_root_token(same).is_some(),
                "self-assignment must not retire the root still owned by the cell"
            );
            assert_eq!(thaw_json_root_unpin(second.result_lease), 1);

            thaw_arena::thaw_arena_reset();
            assert!(
                arena_owned_json_root_token(same).is_some(),
                "the cell edge keeps the self-assigned root alive through reset"
            );
            drop(owner_root);
            thaw_arena::thaw_arena_reset();
            assert!(
                arena_owned_json_root_token(same).is_none(),
                "the one remaining cell owner retires the root exactly once"
            );
        })
        .join()
        .unwrap();
    }

    #[test]
    fn temporary_json_root_pin_defers_reset_destruction_until_unpin() {
        std::thread::spawn(|| {
            thaw_arena::thaw_arena_enable_tracing();
            let value = thaw_json_track_arena_owned_root(leak(Value::Null));
            let pin = thaw_json_root_pin(value);
            assert_ne!(pin, 0, "tracked borrowed roots can be leased");

            // A terminal reset requests destruction, but the expression guard
            // still owns the dependency and its arena token.
            reset_arena_owned_json_roots(false);
            assert!(arena_owned_roots(|roots| roots
                .borrow()
                .contains_key(&(value as usize))));
            assert_eq!(thaw_json_root_unpin(pin), 1);
            assert!(!arena_owned_roots(|roots| roots
                .borrow()
                .contains_key(&(value as usize))));
        })
        .join()
        .unwrap();
    }

    #[test]
    fn native_wtf8_array_push_preserves_nul_surrogates_and_null() {
        let array = thaw_json_array_new();
        let native = thaw_arena::owned_string(b"left\0\xed\xa0\x80right");
        thaw_json_array_push_native_wtf8_string(array, native);
        thaw_json_array_push_native_wtf8_string(array, std::ptr::null());
        let items = unsafe { &*array }.as_array().unwrap();
        match &*items[0] {
            Value::Wtf8(bytes) => assert_eq!(bytes, b"left\0\xed\xa0\x80right"),
            _ => panic!("expected full native WTF-8 string"),
        }
        assert!(matches!(&*items[1], Value::Null));
        unsafe {
            thaw_arena::destroy_string(native);
            thaw_json_destroy(array);
        }
    }

    static TLS_DROP_HOST_RELEASES: std::sync::atomic::AtomicUsize =
        std::sync::atomic::AtomicUsize::new(0);

    extern "C" fn tls_drop_host_release(_: u64) -> u8 {
        TLS_DROP_HOST_RELEASES.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        1
    }

    thread_local! {
        static TLS_DROP_HOST_HOLDER: RefCell<Option<Rc<HostLease>>> = const { RefCell::new(None) };
    }

    #[test]
    fn host_lease_release_survives_decode_tls_destruction() {
        const CHILD_ENV: &str = "THAW_TEST_HOST_LEASE_TLS_DROP_CHILD";
        if std::env::var_os(CHILD_ENV).is_some() {
            std::thread::spawn(|| {
                // Initialize the lease-owning TLS first; TLS destructors run in reverse order.
                TLS_DROP_HOST_HOLDER.with(|holder| {
                    *holder.borrow_mut() = Some(Rc::new(HostLease {
                        handle: 1,
                        release: tls_drop_host_release,
                        error_frame: Default::default(),
                    }));
                });
                TYPED_DECODE_SCOPES.with(|scopes| scopes.borrow_mut().push(None));
            })
            .join()
            .unwrap();
            assert_eq!(
                TLS_DROP_HOST_RELEASES.load(std::sync::atomic::Ordering::SeqCst),
                1
            );
            return;
        }

        let result = std::process::Command::new(std::env::current_exe().unwrap())
            .arg("host_lease_release_survives_decode_tls_destruction")
            .arg("--nocapture")
            .env(CHILD_ENV, "1")
            .output()
            .unwrap();
        assert!(
            result.status.success(),
            "TLS-destructor child failed: {}",
            String::from_utf8_lossy(&result.stderr)
        );
    }

    #[test]
    fn exception_owned_json_root_survives_reset_until_packet_lease_drops() {
        let value = thaw_json_track_arena_owned_root(leak(Value::Null));
        let lease = exception_json_root_lease(value).expect("tracked root lease");
        reset_arena_owned_json_roots(false);
        assert!(arena_owned_roots(|roots| roots
            .borrow()
            .contains_key(&(value as usize))));
        unsafe { thaw_json_destroy(value) };
        assert!(arena_owned_roots(|roots| roots
            .borrow()
            .contains_key(&(value as usize))));
        drop(lease);
        assert!(!arena_owned_roots(|roots| roots
            .borrow()
            .contains_key(&(value as usize))));
    }

    thread_local! {
        static HOST_RELEASES: Cell<usize> = const { Cell::new(0) };
        static CLEANUP_HOST_RELEASES: Cell<usize> = const { Cell::new(0) };
        static TYPED_SCOPE_RETAINS: Cell<usize> = const { Cell::new(0) };
        static REENTRANT_SOURCE: Cell<*mut Value> = const { Cell::new(std::ptr::null_mut()) };
        static REENTRANT_CHILD: Cell<*mut Value> = const { Cell::new(std::ptr::null_mut()) };
        static NESTED_DESTROY: Cell<*mut Value> = const { Cell::new(std::ptr::null_mut()) };
        static NAPI_RETAINS: Cell<usize> = const { Cell::new(0) };
        static NAPI_RELEASES: Cell<usize> = const { Cell::new(0) };
        static TRACKED_REENTRANT_ROOTS: Cell<(usize, usize)> = const { Cell::new((0, 0)) };
        static TRACKED_RELEASE_REENTERED: Cell<bool> = const { Cell::new(false) };
        static REENTRANT_BINDING_CELL: Cell<(usize, usize, usize)> = const { Cell::new((0, 0, 0)) };
        static REENTRANT_BINDING_ACTIVE: Cell<bool> = const { Cell::new(false) };
        static NESTED_ARENA_RELEASE_ARMED: Cell<bool> = const { Cell::new(false) };
        static NESTED_ARENA_FRESH: Cell<usize> = const { Cell::new(0) };
        static NESTED_ARENA_FRESH_TOKEN: Cell<usize> = const { Cell::new(0) };
        static NESTED_ARENA_FRESH_FROZEN: Cell<bool> = const { Cell::new(false) };
        static NESTED_ARENA_FRESH_FROZEN_AFTER: Cell<bool> = const { Cell::new(false) };
        static NESTED_ARENA_ALIAS: Cell<(usize, usize)> = const { Cell::new((0, 0)) };
        static NESTED_ARENA_ALIAS_AFTER: Cell<usize> = const { Cell::new(0) };
        static HOST_ARRAY_TEST_LENGTH: Cell<f64> = const { Cell::new(5.0) };
        static HOST_ARRAY_TEST_FAIL_GET: Cell<bool> = const { Cell::new(false) };
        static HOST_ARRAY_TEST_FAIL_INDEX: Cell<i32> = const { Cell::new(-1) };
        static HOST_ARRAY_TEST_GETS: Cell<usize> = const { Cell::new(0) };
        static HOST_ARRAY_TEST_QUERY3: Cell<usize> = const { Cell::new(0) };
        static HOST_ARRAY_TEST_FUNCTION_QUERY3: Cell<usize> = const { Cell::new(0) };
    }

    extern "C" fn host_array_test_retain(_: u64) -> u8 {
        1
    }

    extern "C" fn host_array_test_release(_: u64) -> u8 {
        1
    }

    extern "C" fn host_array_test_query(handle: u64, operation: u8) -> HostTextResult {
        if operation == 3 {
            HOST_ARRAY_TEST_QUERY3.with(|count| count.set(count.get() + 1));
            if handle == 10 {
                HOST_ARRAY_TEST_FUNCTION_QUERY3.with(|count| count.set(count.get() + 1));
            }
        }
        let value = match (handle, operation) {
            (6, 0) => b"string".as_slice(),
            (6, 3) => br#""line\n\ud800""#.as_slice(),
            (7, 0) => b"object".as_slice(),
            (7, 3) => br#""custom label""#.as_slice(),
            (10, 0) => b"function".as_slice(),
            (12..=14, 0) => b"function".as_slice(),
            (18, 0) => b"symbol".as_slice(),
            (18, 3) => br#""Symbol(s)""#.as_slice(),
            (19, 0) => b"function".as_slice(),
            (20, 0) => b"function".as_slice(),
            (15, 0) => b"number".as_slice(),
            (15, 10) => b"42".as_slice(),
            (16, 0) => b"object".as_slice(),
            (16, 7) => b"1".as_slice(),
            (17, 0) => b"undefined".as_slice(),
            (11, 0) => b"string".as_slice(),
            (11, 3) => br#""describe""#.as_slice(),
            (1, 4) => b"1".as_slice(),
            (5, 11) => b"1".as_slice(),
            (8, 22) => b"1".as_slice(),
            (9, 22) => b"0".as_slice(),
            (1, 0) => b"object".as_slice(),
            (1, 7) => b"0".as_slice(),
            (2, 0) => b"number".as_slice(),
            (2, 10) => {
                return HostTextResult {
                    value: thaw_arena::owned_string(
                        HOST_ARRAY_TEST_LENGTH
                            .with(Cell::get)
                            .to_string()
                            .as_bytes(),
                    ),
                    error: std::ptr::null(),
                };
            }
            (3, 0) => b"number".as_slice(),
            (3, 10) => b"12".as_slice(),
            (4, 0) => b"number".as_slice(),
            (4, 10) => b"27".as_slice(),
            (other, 4) if other != 1 => b"0".as_slice(),
            _ => b"object".as_slice(),
        };
        HostTextResult {
            value: thaw_arena::owned_string(value),
            error: std::ptr::null(),
        }
    }

    extern "C" fn host_array_test_get(handle: u64, key: *const c_char) -> HostHandleResult {
        HOST_ARRAY_TEST_GETS.with(|count| count.set(count.get() + 1));
        if HOST_ARRAY_TEST_FAIL_GET.with(Cell::get) {
            return HostHandleResult {
                value: 0,
                error: thaw_arena::owned_string(b"length getter failed"),
            };
        }
        let key = to_str(key);
        let failed_index = HOST_ARRAY_TEST_FAIL_INDEX.with(Cell::get);
        if (key == r#""0""# && failed_index == 0) || (key == r#""1""# && failed_index == 1) {
            return HostHandleResult {
                value: 0,
                error: thaw_arena::owned_string(b"index getter failed"),
            };
        }
        let value = match (handle, key.as_str()) {
            (10, r#""name""#) => 11,
            (12, r#""name""#) => 15,
            (13, r#""name""#) => 16,
            (14, r#""name""#) => 17,
            (19, r#""name""#) => 19,
            (20, r#""name""#) => 18,
            (1 | 5, r#""length""#) => 2,
            (1 | 5, r#""0""#) => 3,
            (1 | 5, r#""1""#) => 4,
            _ => 0,
        };
        HostHandleResult {
            value,
            error: std::ptr::null(),
        }
    }

    fn install_host_array_test_operations() {
        HOST_OPERATIONS.with(|slot| {
            slot.set(Some(HostOperations {
                retain: host_array_test_retain,
                release: host_array_test_release,
                get: host_array_test_get,
                query: host_array_test_query,
                date_set: unused_typed_scope_date,
                set: unused_typed_scope_set,
                predicate: unused_typed_scope_predicate,
                enumerate: unused_typed_scope_text,
            }))
        });
    }

    fn host_array_test_value(handle: u64) -> *mut Value {
        leak(Value::Host(Rc::new(HostLease {
            handle,
            release: host_array_test_release,
            error_frame: Default::default(),
        })))
    }

    #[test]
    fn host_function_inspection_formats_non_string_names() {
        std::thread::spawn(|| {
            install_host_array_test_operations();
            for (handle, expected) in [
                (12, "[Function: 42]"),
                (13, "[Function: null]"),
                (14, "[Function: undefined]"),
                (20, "[Function: Symbol(s)]"),
                (
                    19,
                    "[Function: [Function: [Function: [Function: [Function]]]]]",
                ),
            ] {
                let function = host_array_test_value(handle);
                let text = thaw_json_console_string(function);
                assert_eq!(read_c_string(text), expected);
                unsafe {
                    thaw_cstring_destroy(text.cast_mut());
                    thaw_json_destroy(function);
                }
            }
        })
        .join()
        .unwrap();
    }

    #[test]
    fn collection_replacer_stops_after_a_host_getter_error() {
        std::thread::spawn(|| {
            extern "C" fn collection_query(handle: u64, operation: u8) -> HostTextResult {
                if operation == 24 {
                    HostTextResult {
                        value: thaw_arena::owned_string(b"map"),
                        error: std::ptr::null(),
                    }
                } else {
                    host_array_test_query(handle, operation)
                }
            }
            install_host_array_test_operations();
            HOST_OPERATIONS.with(|slot| {
                let mut operations = slot.get().unwrap();
                operations.query = collection_query;
                slot.set(Some(operations));
            });
            HOST_ARRAY_TEST_GETS.with(|count| count.set(0));
            HOST_ARRAY_TEST_FAIL_GET.with(|fail| fail.set(true));
            let value = host_array_test_value(8);
            begin_stringify();
            let _ = filtered_json_omitting_undefined(
                unsafe { &*value },
                &[b"first".to_vec(), b"second".to_vec()],
            );
            HOST_ARRAY_TEST_GETS.with(|count| assert_eq!(count.get(), 1));
            assert_eq!(
                read_c_string(thaw_json_take_host_error()),
                "length getter failed"
            );
            unsafe { thaw_json_destroy(value) };
        })
        .join()
        .unwrap();
    }

    #[test]
    fn borrowed_tracked_handle_lookup_checks_root_membership_before_deref() {
        std::thread::spawn(|| {
            let invalid = 0x10usize as *const Value;
            assert_eq!(unsafe { thaw_json_borrowed_tracked_handle_id(invalid) }, 0);

            let untracked = host_array_test_value(8);
            assert_eq!(
                unsafe { thaw_json_borrowed_tracked_handle_id(untracked) },
                0
            );
            unsafe { thaw_json_destroy(untracked) };

            let tracked = thaw_json_track_arena_owned_root(host_array_test_value(9));
            assert_eq!(unsafe { thaw_json_borrowed_tracked_handle_id(tracked) }, 9);
            unsafe { thaw_json_destroy(tracked) };

            let forged = thaw_json_track_arena_owned_root(parse(r#"{"__thaw_js_handle_id__":9}"#));
            assert_eq!(unsafe { thaw_json_borrowed_tracked_handle_id(forged) }, 0);
            unsafe { thaw_json_destroy(forged) };
        })
        .join()
        .unwrap();
    }

    #[test]
    fn tracked_root_membership_is_per_thread_but_the_handle_id_is_not() {
        // The packet's recorded handle id is read on whichever thread finishes the Promise, while
        // the tracked-root table is thread-local: the id resolves on any thread, the lookup only here.
        let address = std::thread::spawn(|| {
            let tracked = thaw_json_track_arena_owned_root(host_array_test_value(9));
            tracked as usize
        })
        .join()
        .unwrap();
        let value = address as *const Value;
        assert_eq!(unsafe { thaw_json_borrowed_handle_id(value) }, 9);
        assert_eq!(unsafe { thaw_json_borrowed_tracked_handle_id(value) }, 0);
    }

    fn host_array_test_length(handle: u64) -> i64 {
        let value = host_array_test_value(handle);
        let length = thaw_json_array_length(value);
        unsafe { thaw_json_destroy(value) };
        length
    }

    #[test]
    fn host_error_family_query_only_authenticates_host_values() {
        std::thread::spawn(|| {
            install_host_array_test_operations();
            let error = host_array_test_value(8);
            let ordinary = host_array_test_value(9);
            let plain = thaw_json_object_new();
            assert_eq!(unsafe { thaw_json_is_host_error_family(error) }, 1);
            assert_eq!(unsafe { thaw_json_is_host_error_family(ordinary) }, 0);
            assert_eq!(unsafe { thaw_json_is_host_error_family(plain) }, 0);
            unsafe {
                thaw_json_destroy(error);
                thaw_json_destroy(ordinary);
                thaw_json_destroy(plain);
            }
        })
        .join()
        .unwrap();
    }

    #[test]
    fn host_inspector_decodes_query_envelopes_once_and_quotes_actual_strings() {
        std::thread::spawn(|| {
            install_host_array_test_operations();
            HOST_ARRAY_TEST_QUERY3.with(|count| count.set(0));

            let string = host_array_test_value(6);
            let text = thaw_json_console_string(string);
            assert_eq!(read_c_string(text), "'line\\n\\ud800'");
            unsafe {
                thaw_cstring_destroy(text.cast_mut());
                thaw_json_destroy(string);
            }
            assert_eq!(HOST_ARRAY_TEST_QUERY3.with(Cell::get), 1);

            HOST_ARRAY_TEST_QUERY3.with(|count| count.set(0));
            let custom = host_array_test_value(7);
            let text = thaw_json_console_string(custom);
            assert_eq!(read_c_string(text), "custom label");
            unsafe {
                thaw_cstring_destroy(text.cast_mut());
                thaw_json_destroy(custom);
            }
            assert_eq!(HOST_ARRAY_TEST_QUERY3.with(Cell::get), 1);

            HOST_ARRAY_TEST_FUNCTION_QUERY3.with(|count| count.set(0));
            let function = host_array_test_value(10);
            let text = thaw_json_console_string(function);
            assert_eq!(read_c_string(text), "[Function: describe]");
            unsafe {
                thaw_cstring_destroy(text.cast_mut());
                thaw_json_destroy(function);
            }
            assert_eq!(
                HOST_ARRAY_TEST_FUNCTION_QUERY3.with(Cell::get),
                0,
                "function inspection should read its name instead of stringifying source"
            );
        })
        .join()
        .unwrap();
    }

    #[test]
    fn host_array_length_reads_length_property_and_propagates_getter_errors() {
        std::thread::spawn(|| {
            install_host_array_test_operations();
            HOST_ARRAY_TEST_LENGTH.with(|length| length.set(5.0));
            HOST_ARRAY_TEST_FAIL_GET.with(|fail| fail.set(false));
            HOST_ARRAY_TEST_GETS.with(|count| count.set(0));
            assert_eq!(host_array_test_length(1), 5);
            assert_eq!(HOST_ARRAY_TEST_GETS.with(Cell::get), 1);
            assert!(thaw_json_take_host_error().is_null());

            HOST_ARRAY_TEST_FAIL_GET.with(|fail| fail.set(true));
            assert_eq!(host_array_test_length(1), 0);
            let error = thaw_json_take_host_error();
            assert_eq!(to_str(error), "length getter failed");
            unsafe { thaw_arena::destroy_string(error.cast_mut()) };

            HOST_ARRAY_TEST_FAIL_GET.with(|fail| fail.set(false));
            HOST_ARRAY_TEST_LENGTH.with(|length| length.set(1.5));
            assert_eq!(host_array_test_length(1), 0);
            let error = thaw_json_take_host_error();
            assert_eq!(to_str(error), "Invalid host array length");
            unsafe { thaw_arena::destroy_string(error.cast_mut()) };

            HOST_ARRAY_TEST_LENGTH.with(|length| length.set(5.0));
            let gets = HOST_ARRAY_TEST_GETS.with(Cell::get);
            assert_eq!(host_array_test_length(3), 0);
            assert_eq!(HOST_ARRAY_TEST_GETS.with(Cell::get), gets);
            assert!(thaw_json_take_host_error().is_null());
        })
        .join()
        .unwrap();
    }

    #[test]
    fn host_buffer_length_reads_length_property_and_propagates_getter_errors() {
        std::thread::spawn(|| {
            install_host_array_test_operations();
            HOST_ARRAY_TEST_LENGTH.with(|length| length.set(2.0));
            HOST_ARRAY_TEST_FAIL_GET.with(|fail| fail.set(false));
            HOST_ARRAY_TEST_FAIL_INDEX.with(|index| index.set(-1));
            HOST_ARRAY_TEST_GETS.with(|count| count.set(0));
            assert_eq!(host_array_test_length(5), 2);
            assert_eq!(HOST_ARRAY_TEST_GETS.with(Cell::get), 1);
            assert!(thaw_json_take_host_error().is_null());

            HOST_ARRAY_TEST_FAIL_GET.with(|fail| fail.set(true));
            assert_eq!(host_array_test_length(5), 0);
            let error = thaw_json_take_host_error();
            assert_eq!(to_str(error), "length getter failed");
            unsafe { thaw_arena::destroy_string(error.cast_mut()) };

            HOST_ARRAY_TEST_FAIL_GET.with(|fail| fail.set(false));
            HOST_ARRAY_TEST_GETS.with(|count| count.set(0));
            HOST_ARRAY_TEST_FAIL_INDEX.with(|index| index.set(1));
            let value = host_array_test_value(5);
            assert!(thaw_json_to_number_array(value).is_null());
            let error = thaw_json_take_host_error();
            assert_eq!(to_str(error), "index getter failed");
            unsafe {
                thaw_arena::destroy_string(error.cast_mut());
                thaw_json_destroy(value);
            }
        })
        .join()
        .unwrap();
    }

    #[test]
    fn number_array_conversion_reads_host_array_elements() {
        std::thread::spawn(|| {
            install_host_array_test_operations();
            HOST_ARRAY_TEST_LENGTH.with(|length| length.set(2.0));
            HOST_ARRAY_TEST_FAIL_GET.with(|fail| fail.set(false));
            HOST_ARRAY_TEST_FAIL_INDEX.with(|index| index.set(-1));
            HOST_ARRAY_TEST_GETS.with(|count| count.set(0));
            let value = host_array_test_value(1);
            let native = thaw_json_to_number_array(value);
            assert!(!native.is_null());
            assert_eq!(HOST_ARRAY_TEST_GETS.with(Cell::get), 3);
            unsafe {
                assert_eq!((native as *const i64).read(), 2);
                assert_eq!((native.add(8) as *const f64).read(), 12.0);
                assert_eq!((native.add(16) as *const f64).read(), 27.0);
                thaw_json_destroy(value);
            }
            assert!(thaw_json_take_host_error().is_null());

            HOST_ARRAY_TEST_FAIL_INDEX.with(|index| index.set(0));
            let value = host_array_test_value(1);
            assert!(thaw_json_to_number_array(value).is_null());
            let error = thaw_json_take_host_error();
            assert_eq!(to_str(error), "index getter failed");
            unsafe {
                thaw_arena::destroy_string(error.cast_mut());
                thaw_json_destroy(value);
            }
        })
        .join()
        .unwrap();
    }

    #[test]
    fn number_array_conversion_reads_an_arraybuffer_lease_as_bytes_under_thaw_js() {
        std::thread::spawn(|| {
            extern "C" fn arraybuffer_query(handle: u64, operation: u8) -> HostTextResult {
                let text: &[u8] = match (handle, operation) {
                    (21, 4) | (21, 11) => b"0",
                    (21, 31) => b"[1,2]",
                    _ => b"null",
                };
                HostTextResult {
                    value: thaw_arena::owned_string(text),
                    error: std::ptr::null(),
                }
            }
            HOST_OPERATIONS.with(|slot| {
                slot.set(Some(HostOperations {
                    retain: host_array_test_retain,
                    release: host_array_test_release,
                    get: host_array_test_get,
                    query: arraybuffer_query,
                    date_set: unused_typed_scope_date,
                    set: unused_typed_scope_set,
                    predicate: unused_typed_scope_predicate,
                    enumerate: unused_typed_scope_text,
                }))
            });
            thaw_json_set_js_engine(1);
            let value = host_array_test_value(21);
            let native = thaw_json_to_number_array(value);
            assert!(!native.is_null());
            unsafe {
                assert_eq!((native as *const i64).read(), 2);
                assert_eq!((native.add(8) as *const f64).read(), 1.0);
                assert_eq!((native.add(16) as *const f64).read(), 2.0);
                thaw_json_destroy(value);
            }
            assert!(thaw_json_take_host_error().is_null());

            // a lease that answers null for op 31 keeps today's empty conversion
            let value = host_array_test_value(22);
            let native = thaw_json_to_number_array(value);
            assert!(!native.is_null());
            assert_eq!(unsafe { (native as *const i64).read() }, 0);
            unsafe { thaw_json_destroy(value) };

            // a program with no JS engine (engine 0) never asks op 31
            thaw_json_set_js_engine(0);
            let value = host_array_test_value(21);
            let native = thaw_json_to_number_array(value);
            assert_eq!(unsafe { (native as *const i64).read() }, 0);
            unsafe { thaw_json_destroy(value) };
        })
        .join()
        .unwrap();
    }

    #[test]
    fn host_arraybuffer_predicate_follows_op_31_under_thaw_js_only() {
        std::thread::spawn(|| {
            extern "C" fn predicate_query(handle: u64, operation: u8) -> HostTextResult {
                let text: &[u8] = match (handle, operation) {
                    // an ArrayBuffer lease: not an array, not a Buffer, op 31 has its bytes
                    (21, 4) | (21, 11) => b"0",
                    (21, 31) => b"[1,2]",
                    // an array lease
                    (22, 4) => b"1",
                    (22, 31) => b"null",
                    // a lease op 31 does not answer for (a plain object)
                    (23, 4) | (23, 11) => b"0",
                    (23, 31) => b"null",
                    _ => b"null",
                };
                HostTextResult {
                    value: thaw_arena::owned_string(text),
                    error: std::ptr::null(),
                }
            }
            HOST_OPERATIONS.with(|slot| {
                slot.set(Some(HostOperations {
                    retain: host_array_test_retain,
                    release: host_array_test_release,
                    get: host_array_test_get,
                    query: predicate_query,
                    date_set: unused_typed_scope_date,
                    set: unused_typed_scope_set,
                    predicate: unused_typed_scope_predicate,
                    enumerate: unused_typed_scope_text,
                }))
            });
            let lease = |handle| {
                leak(Value::Host(Rc::new(HostLease {
                    handle,
                    release: host_array_test_release,
                    error_frame: Default::default(),
                })))
            };
            thaw_json_set_js_engine(1);
            let arraybuffer = lease(21);
            assert_eq!(unsafe { thaw_json_is_host_arraybuffer(arraybuffer) }, 1);
            let array = lease(22);
            assert_eq!(unsafe { thaw_json_is_host_arraybuffer(array) }, 0);
            let plain = lease(23);
            assert_eq!(unsafe { thaw_json_is_host_arraybuffer(plain) }, 0);
            let number = leak(Value::Null);
            assert_eq!(unsafe { thaw_json_is_host_arraybuffer(number) }, 0);

            // a program with no JS engine (engine 0) never reads the bytes
            thaw_json_set_js_engine(0);
            assert_eq!(unsafe { thaw_json_is_host_arraybuffer(arraybuffer) }, 0);
            for value in [arraybuffer, array, plain, number] {
                unsafe { thaw_json_destroy(value) };
            }
        })
        .join()
        .unwrap();
    }

    extern "C" fn retain_test_napi_handle(handle: u64) -> u64 {
        if handle != 17 {
            return 0;
        }
        NAPI_RETAINS.with(|count| {
            let next = count.get() + 1;
            count.set(next);
            117 + next as u64
        })
    }

    extern "C" fn release_test_napi_reference(reference: u64) -> u8 {
        assert!((118..=120).contains(&reference));
        NAPI_RELEASES.with(|count| count.set(count.get() + 1));
        1
    }

    extern "C" fn count_host_release(_handle: u64) -> u8 {
        HOST_RELEASES.with(|count| count.set(count.get() + 1));
        1
    }

    extern "C" fn release_host_with_nested_reset(_handle: u64) -> u8 {
        HOST_RELEASES.with(|count| count.set(count.get() + 1));
        if NESTED_ARENA_RELEASE_ARMED.with(|armed| armed.replace(false)) {
            let fresh = thaw_json_track_arena_owned_root(leak(Value::shared_object(Fields::new())));
            let token = arena_owned_json_root_token(fresh).unwrap_or(0);
            let frozen = unsafe { thaw_object_set_state(token as *const u8, 3) };
            let adapter = thaw_arena::thaw_arena_alloc(8, 8);
            let original = thaw_arena::thaw_arena_alloc(8, 8);
            if !adapter.is_null() && !original.is_null() {
                thaw_closure_alias_register(adapter, original);
            }
            NESTED_ARENA_FRESH.with(|pointer| pointer.set(fresh as usize));
            NESTED_ARENA_FRESH_TOKEN.with(|pointer| pointer.set(token));
            NESTED_ARENA_FRESH_FROZEN.with(|state| state.set(frozen));
            NESTED_ARENA_ALIAS.with(|alias| alias.set((adapter as usize, original as usize)));

            thaw_arena::thaw_arena_reset();

            NESTED_ARENA_FRESH_FROZEN_AFTER
                .with(|state| state.set(unsafe { thaw_object_state(token as *const u8, 2) }));
            NESTED_ARENA_ALIAS_AFTER
                .with(|resolved| resolved.set(thaw_closure_alias_resolve(adapter) as usize));
        }
        1
    }

    extern "C" fn release_and_destroy_other_tracked_root(handle: u64) -> u8 {
        HOST_RELEASES.with(|count| count.set(count.get() + 1));
        if !TRACKED_RELEASE_REENTERED.with(|active| active.replace(true)) {
            let (first, second) = TRACKED_REENTRANT_ROOTS.with(Cell::get);
            let other = if handle == 41 { second } else { first };
            assert_ne!(other, 0);
            unsafe { thaw_json_destroy(other as *mut Value) };
        }
        1
    }

    extern "C" fn release_and_overwrite_same_json_binding(_handle: u64) -> u8 {
        if !REENTRANT_BINDING_ACTIVE.with(|active| active.replace(true)) {
            let (owner, slot, source) = REENTRANT_BINDING_CELL.with(Cell::get);
            assert_ne!(owner, 0);
            assert_ne!(slot, 0);
            assert_ne!(source, 0);
            let owner = owner as *mut u8;
            let slot = slot as *mut *mut Value;
            let source = source as *mut Value;
            let (key, edge_owner) = json_arena_binding_owner_key(owner, slot).unwrap();
            let result = unsafe { store_json_binding(key, slot, edge_owner, source, 0) };
            assert!(result.error.is_null());
            assert_ne!(result.result_lease, 0);
            assert_eq!(thaw_json_root_unpin(result.result_lease), 1);
            REENTRANT_BINDING_ACTIVE.with(|active| active.set(false));
        }
        1
    }

    extern "C" fn retain_typed_scope_host(_handle: u64) -> u8 {
        TYPED_SCOPE_RETAINS.with(|count| count.set(count.get() + 1));
        1
    }

    extern "C" fn release_with_cleanup_host_error(_handle: u64) -> u8 {
        CLEANUP_HOST_RELEASES.with(|count| count.set(count.get() + 1));
        set_host_error("cleanup callback error".into());
        1
    }

    extern "C" fn reentrant_typed_scope_get(_: u64, _: *const c_char) -> HostHandleResult {
        let source = REENTRANT_SOURCE.with(Cell::get);
        let child = thaw_json_get(source, c"x".as_ptr());
        REENTRANT_CHILD.with(|slot| slot.set(child));
        HostHandleResult {
            value: 0,
            error: std::ptr::null(),
        }
    }

    extern "C" fn unused_typed_scope_set(
        _: u64,
        _: *const c_char,
        _: *const c_char,
    ) -> HostHandleResult {
        HostHandleResult {
            value: 1,
            error: std::ptr::null(),
        }
    }

    extern "C" fn unused_typed_scope_predicate(
        _: u64,
        _: *const c_char,
        _: u8,
    ) -> HostHandleResult {
        HostHandleResult {
            value: 0,
            error: std::ptr::null(),
        }
    }

    extern "C" fn unused_typed_scope_text(_: u64, _: u8) -> HostTextResult {
        HostTextResult {
            value: std::ptr::null(),
            error: std::ptr::null(),
        }
    }

    extern "C" fn callback_origin_test_query(handle: u64, operation: u8) -> HostTextResult {
        assert_eq!(operation, 14);
        let kind = if handle == 42 {
            b"1".as_slice()
        } else {
            b"0".as_slice()
        };
        HostTextResult {
            value: thaw_arena::owned_string(kind),
            error: std::ptr::null(),
        }
    }

    extern "C" fn cleanup_test_host_query(_: u64, _: u8) -> HostTextResult {
        HostTextResult {
            value: thaw_arena::owned_string(b"object"),
            error: std::ptr::null(),
        }
    }

    extern "C" fn owned_receiver_test_host_query(_: u64, operation: u8) -> HostTextResult {
        let value = if operation == 7 {
            b"0".as_slice()
        } else {
            b"object".as_slice()
        };
        HostTextResult {
            value: thaw_arena::owned_string(value),
            error: std::ptr::null(),
        }
    }

    extern "C" fn unused_typed_scope_date(_: u64, _: f64) -> HostTextResult {
        HostTextResult {
            value: std::ptr::null(),
            error: std::ptr::null(),
        }
    }

    extern "C" fn release_and_destroy_nested(_handle: u64) -> u8 {
        NESTED_DESTROY.with(|slot| {
            let nested = slot.replace(std::ptr::null_mut());
            assert!(!nested.is_null());
            unsafe { thaw_json_destroy(nested) };
        });
        count_host_release(0)
    }

    fn parse(s: &str) -> *mut Value {
        let c = CString::new(s).unwrap();
        thaw_json_parse(c.as_ptr())
    }

    #[test]
    fn object_keys_preserve_utf16_identity_through_native_operations() {
        let object = parse(r#"{"\ud800":1,"\ud801":2,"x\u0000y":3}"#);
        let first = thaw_arena::arena_string(&wtf8_encode_utf16(&[0xD800]));
        let second = thaw_arena::arena_string(&wtf8_encode_utf16(&[0xD801]));
        let nul = thaw_arena::arena_string(b"x\0y");
        assert_eq!(thaw_json_as_number(thaw_json_get(object, first)), 1.0);
        assert_eq!(thaw_json_as_number(thaw_json_get(object, second)), 2.0);
        assert_eq!(thaw_json_as_number(thaw_json_get(object, nul)), 3.0);
        assert_eq!(unsafe { thaw_json_has_own(object, second) }, 1);
        let keys = unsafe { thaw_json_keys(object) };
        assert_eq!(unsafe { keys.cast::<u64>().read() }, 3);
        for (index, expected) in [
            wtf8_encode_utf16(&[0xD800]),
            wtf8_encode_utf16(&[0xD801]),
            b"x\0y".to_vec(),
        ]
        .iter()
        .enumerate()
        {
            let key = unsafe { keys.add(8 + index * 8).cast::<*const c_char>().read() };
            assert_eq!(unsafe { CStr::from_ptr(key) }.to_bytes(), expected);
        }
        assert_eq!(
            read_c_string(thaw_json_stringify(object)),
            r#"{"\ud800":1,"\ud801":2,"x\u0000y":3}"#
        );
        let selected = alloc_pointer_array(vec![second.cast(), first.cast()]);
        assert_eq!(
            read_c_string(thaw_json_stringify_keys(object, selected, std::ptr::null())),
            r#"{"\ud801":2,"\ud800":1}"#
        );
        let child = parse("{}");
        unsafe { thaw_json_set_prototype(child, object) };
        assert_eq!(thaw_json_as_number(thaw_json_get(child, second)), 2.0);
        assert_eq!(thaw_json_has(child, second), 1);
        thaw_json_object_set_number(object, first, 5.0);
        assert_eq!(thaw_json_as_number(thaw_json_get(object, first)), 5.0);
        assert_eq!(thaw_json_as_number(thaw_json_get(object, second)), 2.0);
        assert_eq!(thaw_json_object_delete(object, first), 1);
        assert_eq!(unsafe { thaw_json_has_own(object, first) }, 0);
        assert_eq!(thaw_json_as_number(thaw_json_get(object, second)), 2.0);
    }

    #[test]
    fn object_keys_normalize_equivalent_astral_spellings() {
        let object = parse("{\"😀\":1,\"\\ud83d\\ude00\":2}");
        let pair = thaw_arena::arena_string(
            &[wtf8_encode_utf16(&[0xD83D]), wtf8_encode_utf16(&[0xDE00])].concat(),
        );
        assert_eq!(thaw_json_as_number(thaw_json_get(object, pair)), 2.0);
        assert_eq!(
            unsafe { object.as_ref() }
                .and_then(|v| v.as_object())
                .unwrap()
                .len(),
            1
        );
    }

    #[test]
    fn symbol_key_wire_is_excluded_from_string_enumeration() {
        for key in [
            &b"\x031:secret"[..],
            b"\x032",
            b"\x03R7:shared",
            b"\x1f@@iterator",
        ] {
            assert!(is_symbol_key_wire(key), "{key:?}");
        }
        for key in [
            &b"visible"[..],
            b"\x03",
            b"\x03x",
            b"\x03R",
            b"123",
            b"\x031x",
        ] {
            assert!(!is_symbol_key_wire(key), "{key:?}");
        }
    }

    #[test]
    fn share_gives_an_independent_owner_of_the_same_containers() {
        assert!(unsafe { thaw_json_share(std::ptr::null()) }.is_null());
        let object = parse(r#"{"answer":42}"#);
        let shared = unsafe { thaw_json_share(object) };
        assert!(!shared.is_null() && shared != object);
        // Same Rc-backed container: a write through one handle is visible in the other.
        let key = CString::new("extra").unwrap();
        thaw_json_object_set_number(object, key.as_ptr(), 7.0);
        assert_eq!(
            thaw_json_as_number(thaw_json_get(shared, key.as_ptr())),
            7.0
        );
        // Destroying the shared owner must not invalidate the borrowed original.
        unsafe { thaw_json_destroy(shared) };
        assert_eq!(
            thaw_json_as_number(thaw_json_get(object, key.as_ptr())),
            7.0
        );
        unsafe { thaw_json_destroy(object) };
    }

    #[test]
    fn deletes_object_properties_and_succeeds_for_missing_keys() {
        let object = parse(r#"{"answer":42}"#);
        let answer = CString::new("answer").unwrap();
        let missing = CString::new("missing").unwrap();
        assert_eq!(thaw_json_object_delete(object, answer.as_ptr()), 1);
        assert_eq!(thaw_json_object_delete(object, missing.as_ptr()), 1);
        assert!(unsafe { object.as_ref() }
            .and_then(|v| v.as_object())
            .is_some_and(|fields| fields.is_empty()));
    }

    fn read_c_string(ptr: *const c_char) -> String {
        unsafe { CStr::from_ptr(ptr) }
            .to_string_lossy()
            .into_owned()
    }

    #[test]
    fn checked_json_bigint_i64_preserves_range_and_rejects_overflow() {
        assert!(thaw_json_take_host_error().is_null());
        let minimum = leak(Value::BigInt(i64::MIN.to_string()));
        let maximum = leak(Value::BigInt(i64::MAX.to_string()));
        assert_eq!(unsafe { thaw_json_as_bigint_i64(minimum) }, i64::MIN);
        assert_eq!(unsafe { thaw_json_as_bigint_i64(maximum) }, i64::MAX);
        unsafe {
            thaw_json_destroy(minimum);
            thaw_json_destroy(maximum);
        }

        let overflow = leak(Value::BigInt("9223372036854775808".into()));
        assert_eq!(unsafe { thaw_json_as_bigint_i64(overflow) }, 0);
        let error = thaw_json_take_host_error();
        assert_eq!(
            read_c_string(error),
            "Json BigInt is outside native i64 range"
        );
        unsafe {
            thaw_cstring_destroy(error.cast_mut());
            thaw_json_destroy(overflow);
        }
        assert!(thaw_json_take_host_error().is_null());
    }

    #[test]
    fn reports_javascript_typeof_categories_for_json_values() {
        for (source, expected) in [
            ("null", "object"),
            ("[]", "object"),
            ("true", "boolean"),
            ("42", "number"),
            (r#""text""#, "string"),
            (r#"{"$__thaw_napi_undefined$":true}"#, "undefined"),
        ] {
            assert_eq!(
                read_c_string(unsafe { thaw_json_typeof(parse(source)) }),
                expected
            );
        }
    }

    #[test]
    fn round_trips_object_field_access() {
        let value = parse(r#"{"name": "thaw", "version": 2, "stable": false}"#);

        let name_key = CString::new("name").unwrap();
        let name = thaw_json_get(value, name_key.as_ptr());
        assert_eq!(read_c_string(thaw_json_as_string(name)), "thaw");

        let version_key = CString::new("version").unwrap();
        let version = thaw_json_get(value, version_key.as_ptr());
        assert_eq!(thaw_json_as_number(version), 2.0);

        let stable_key = CString::new("stable").unwrap();
        let stable = thaw_json_get(value, stable_key.as_ptr());
        assert_eq!(thaw_json_as_bool(stable), 0);
    }

    #[test]
    fn walks_the_prototype_chain_for_dynamic_objects() {
        let proto = parse(r#"{"inherited": 7}"#);
        let object = parse("{}");
        unsafe { thaw_json_set_prototype(object, proto) };

        let inherited = CString::new("inherited").unwrap();
        assert_eq!(
            thaw_json_as_number(thaw_json_get(object, inherited.as_ptr())),
            7.0
        );
        assert_eq!(thaw_json_has(object, inherited.as_ptr()), 1);
        assert_eq!(unsafe { thaw_json_has_own(object, inherited.as_ptr()) }, 0);

        let missing = CString::new("missing").unwrap();
        assert_eq!(
            read_c_string(unsafe { thaw_json_typeof(thaw_json_get(object, missing.as_ptr())) }),
            "undefined"
        );
        assert_eq!(thaw_json_has(object, missing.as_ptr()), 0);
    }

    #[test]
    fn takes_a_field_from_a_consumed_temporary_object() {
        let value = thaw_json_object_new();
        let key = CString::new("answer").unwrap();
        let child = parse("42");
        unsafe { thaw_json_object_set_json_owned(value, key.as_ptr(), child) };
        let answer = unsafe { thaw_json_take(value, key.as_ptr()) };
        assert_eq!(thaw_json_as_number(answer), 42.0);
        unsafe { thaw_json_destroy(answer) };
    }

    #[test]
    fn formats_dynamic_json_like_console_log() {
        assert_eq!(
            read_c_string(thaw_json_console_string(parse(r#""text""#))),
            "text"
        );
        assert_eq!(
            read_c_string(thaw_json_console_string(parse("null"))),
            "null"
        );
        assert_eq!(
            read_c_string(thaw_json_console_string(parse(r#"{"value":1}"#))),
            "{ value: 1 }"
        );
    }

    #[test]
    fn applies_javascript_truthiness_to_json_values() {
        for (source, expected) in [
            ("null", 0),
            ("false", 0),
            ("true", 1),
            ("0", 0),
            ("1", 1),
            (r#"""#, 0),
            (r#""text""#, 1),
            ("[]", 1),
            ("{}", 1),
            (r#"{"$__thaw_napi_undefined$":true}"#, 0),
        ] {
            assert_eq!(thaw_json_as_bool(parse(source)), expected, "{source}");
        }
    }

    #[test]
    fn orders_integer_object_keys_before_string_keys() {
        let value = parse(r#"{"tail":0,"10":"ten","2":"two","01":"leading"}"#);
        assert_eq!(
            read_c_string(thaw_json_stringify(value)),
            r#"{"2":"two","10":"ten","tail":0,"01":"leading"}"#
        );
        let keys = unsafe { thaw_json_keys(value) };
        let names = (0..4)
            .map(|index| {
                read_c_string(unsafe { (keys.add(8 + index * 8) as *const *const c_char).read() })
            })
            .collect::<Vec<_>>();
        assert_eq!(names, ["2", "10", "tail", "01"]);
    }

    #[test]
    fn indexes_into_arrays() {
        let value = parse("[10, 20, 30]");
        assert_eq!(
            thaw_json_as_number(thaw_json_index(value, 0.0, std::ptr::null())),
            10.0
        );
        assert_eq!(
            thaw_json_as_number(thaw_json_index(value, 2.0, std::ptr::null())),
            30.0
        );
    }

    #[test]
    fn array_length_is_a_builtin_not_a_data_field() {
        let value = parse("[1, 2, 3]");
        let length_key = CString::new("length").unwrap();
        assert_eq!(
            thaw_json_as_number(thaw_json_get(value, length_key.as_ptr())),
            3.0
        );

        // An object with an actual field named "length" still works via
        // the normal lookup path.
        let obj = parse(r#"{"length": 42}"#);
        assert_eq!(
            thaw_json_as_number(thaw_json_get(obj, length_key.as_ptr())),
            42.0
        );
    }

    #[test]
    fn buffer_shaped_object_length_is_the_data_array_length() {
        // `{"type":"Buffer","data":[...]}` -- the shape `__thaw_json_
        // binary_replacer` (thaw-js) produces for a real Buffer/
        // TypedArray crossing into a `Json`-typed native callback
        // parameter (an untyped/`any` chunk, e.g. `fs.createReadStream(
        // ...).on('data', chunk => ...)`). `.length` must resolve to the
        // real byte count, not fall through to the plain key-lookup
        // default (which would silently read `Null` -> `0`).
        let value = parse(r#"{"type":"Buffer","data":[1,2,3,4,5]}"#);
        let length_key = CString::new("length").unwrap();
        assert_eq!(
            thaw_json_as_number(thaw_json_get(value, length_key.as_ptr())),
            5.0
        );

        // A plain object that merely happens to have a "type"/"data"
        // pair not shaped like a Buffer keeps the ordinary key lookup.
        let not_a_buffer = parse(r#"{"type":"Widget","data":[1,2,3],"length":99}"#);
        assert_eq!(
            thaw_json_as_number(thaw_json_get(not_a_buffer, length_key.as_ptr())),
            99.0
        );
    }

    fn set_index_on(target: *mut Value, index: f64, value: &str) -> *mut Value {
        let key = CString::new(format!("{}", index)).unwrap();
        unsafe { thaw_json_index_set(target, index, key.as_ptr(), parse(value)) }
    }

    fn index_number(target: *mut Value, index: f64) -> f64 {
        let key = CString::new(format!("{}", index)).unwrap();
        thaw_json_as_number(thaw_json_index(target, index, key.as_ptr()))
    }

    #[test]
    fn buffer_shaped_index_write_stores_into_data_and_reads_back() {
        let buffer = parse(r#"{"type":"Buffer","data":[0,0,0]}"#);
        set_index_on(buffer, 1.0, "5");
        // The write lands in `data`; the wrapper gains no `"1"` key.
        assert_eq!(
            read_c_string(thaw_json_stringify(buffer)),
            r#"{"type":"Buffer","data":[0,5,0]}"#
        );
        assert_eq!(index_number(buffer, 1.0), 5.0);
        assert_eq!(index_number(buffer, 0.0), 0.0);
    }

    #[test]
    fn buffer_shaped_index_write_truncates_to_a_uint8() {
        let buffer = parse(r#"{"type":"Buffer","data":[0,0,0,0]}"#);
        set_index_on(buffer, 0.0, "300");
        set_index_on(buffer, 1.0, "-1");
        set_index_on(buffer, 2.0, "1.7");
        set_index_on(buffer, 3.0, "\"300\"");
        assert_eq!(
            read_c_string(thaw_json_stringify(buffer)),
            r#"{"type":"Buffer","data":[44,255,1,44]}"#
        );
    }

    #[test]
    fn buffer_shaped_out_of_range_index_write_is_a_no_op() {
        let buffer = parse(r#"{"type":"Buffer","data":[1,2]}"#);
        set_index_on(buffer, 2.0, "9");
        set_index_on(buffer, 99.0, "9");
        assert_eq!(
            read_c_string(thaw_json_stringify(buffer)),
            r#"{"type":"Buffer","data":[1,2]}"#
        );
        assert!(index_number(buffer, 2.0).is_nan());
    }

    #[test]
    fn buffer_shaped_negative_or_fractional_index_write_matches_read_key_lookup() {
        // The read path sends a non-index key to the ordinary key lookup,
        // so the write must store under that same key and leave `data` alone.
        let buffer = parse(r#"{"type":"Buffer","data":[7,8]}"#);
        set_index_on(buffer, -1.0, "5");
        set_index_on(buffer, 1.5, "6");
        assert_eq!(index_number(buffer, -1.0), 5.0);
        assert_eq!(index_number(buffer, 1.5), 6.0);
        let data = CString::new("data").unwrap();
        let data = thaw_json_get(buffer, data.as_ptr());
        assert_eq!(read_c_string(thaw_json_stringify(data)), "[7,8]");
    }

    #[test]
    fn buffer_shape_predicate_gates_the_index_write_arm() {
        // No `data` array: a plain object, so the write keeps its key semantics.
        let no_data = parse(r#"{"type":"Buffer"}"#);
        set_index_on(no_data, 0.0, "5");
        assert_eq!(index_number(no_data, 0.0), 5.0);
        let type_key = CString::new("type").unwrap();
        assert_eq!(
            read_c_string(thaw_json_as_string(thaw_json_get(
                no_data,
                type_key.as_ptr()
            ))),
            "Buffer"
        );

        // A same-named pair that is not Buffer-shaped also keeps key semantics.
        let widget = parse(r#"{"type":"Widget","data":[1,2,3]}"#);
        set_index_on(widget, 1.0, "9");
        assert_eq!(index_number(widget, 1.0), 9.0);
        let data = CString::new("data").unwrap();
        let data = thaw_json_get(widget, data.as_ptr());
        assert_eq!(read_c_string(thaw_json_stringify(data)), "[1,2,3]");
    }

    #[test]
    fn plain_array_and_object_index_writes_are_unchanged() {
        let array = parse("[1,2,3]");
        set_index_on(array, 1.0, "9");
        assert_eq!(read_c_string(thaw_json_stringify(array)), "[1,9,3]");

        let object = parse(r#"{"0":"one"}"#);
        set_index_on(object, 0.0, "5");
        assert_eq!(index_number(object, 0.0), 5.0);
    }

    #[test]
    fn returns_object_and_array_keys_in_javascript_order() {
        let object = parse(r#"{"second": 2, "first": 1}"#);
        let keys = unsafe { thaw_json_keys(object) };
        assert_eq!(unsafe { (keys as *const i64).read() }, 2);
        assert_eq!(
            read_c_string(unsafe { (keys.add(8) as *const *const c_char).read() }),
            "second"
        );
        assert_eq!(
            read_c_string(unsafe { (keys.add(16) as *const *const c_char).read() }),
            "first"
        );

        let array = parse("[10, 20]");
        let keys = unsafe { thaw_json_keys(array) };
        assert_eq!(unsafe { (keys as *const i64).read() }, 2);
        assert_eq!(
            read_c_string(unsafe { (keys.add(8) as *const *const c_char).read() }),
            "0"
        );
        assert_eq!(
            read_c_string(unsafe { (keys.add(16) as *const *const c_char).read() }),
            "1"
        );
    }

    #[test]
    fn returns_json_values_and_entries_in_key_order() {
        let object = parse(r#"{"second": 2, "first": "one"}"#);
        let values = unsafe { thaw_json_values(object) };
        assert_eq!(unsafe { (values as *const i64).read() }, 2);
        let second = unsafe { (values.add(8) as *const *mut Value).read() };
        let first = unsafe { (values.add(16) as *const *mut Value).read() };
        assert_eq!(thaw_json_as_number(second), 2.0);
        assert_eq!(read_c_string(thaw_json_as_string(first)), "one");

        let entries = unsafe { thaw_json_entries(object) };
        assert_eq!(unsafe { (entries as *const i64).read() }, 2);
        let first_entry =
            unsafe { unwrap_array_handle((entries.add(8) as *const *mut u8).read()).cast_mut() };
        assert_eq!(unsafe { (first_entry as *const i64).read() }, 2);
        assert_eq!(
            read_c_string(unsafe { (first_entry.add(8) as *const *const c_char).read() }),
            "second"
        );
        let value = unsafe { (first_entry.add(16) as *const *mut Value).read() };
        assert_eq!(thaw_json_as_number(value), 2.0);
    }

    #[test]
    fn detects_owned_json_object_and_array_properties() {
        let object = parse(r#"{"value": 1}"#);
        let value = CString::new("value").unwrap();
        let missing = CString::new("missing").unwrap();
        assert_eq!(unsafe { thaw_json_has_own(object, value.as_ptr()) }, 1);
        assert_eq!(unsafe { thaw_json_has_own(object, missing.as_ptr()) }, 0);

        let array = parse("[10, 20]");
        let zero = CString::new("0").unwrap();
        let leading_zero = CString::new("00").unwrap();
        let length = CString::new("length").unwrap();
        assert_eq!(unsafe { thaw_json_has_own(array, zero.as_ptr()) }, 1);
        assert_eq!(
            unsafe { thaw_json_has_own(array, leading_zero.as_ptr()) },
            0
        );
        assert_eq!(unsafe { thaw_json_has_own(array, length.as_ptr()) }, 1);
    }

    #[test]
    fn compares_json_values_with_same_value_semantics() {
        let number = parse("1");
        let same_number = parse("1");
        let text = parse(r#""thaw""#);
        let object = parse(r#"{"value": 1}"#);
        let equal_object = parse(r#"{"value": 1}"#);
        assert_eq!(unsafe { thaw_json_object_is(number, same_number) }, 1);
        assert_eq!(unsafe { thaw_json_object_is(object, object) }, 1);
        assert_eq!(unsafe { thaw_json_object_is(object, equal_object) }, 0);
        assert_eq!(unsafe { thaw_json_object_is_number(number, 1.0) }, 1);
        assert_eq!(unsafe { thaw_json_object_is_number(number, -0.0) }, 0);
        let thaw = CString::new("thaw").unwrap();
        assert_eq!(
            unsafe { thaw_json_object_is_string(text, thaw.as_ptr()) },
            1
        );
        assert_eq!(unsafe { thaw_json_object_is_bool(parse("true"), true) }, 1);
    }

    #[test]
    fn missing_field_and_out_of_range_index_degrade_to_defaults_not_crashes() {
        let value = parse(r#"{"a": 1}"#);
        let missing_key = CString::new("nope").unwrap();
        let missing = thaw_json_get(value, missing_key.as_ptr());
        // Real `Number(undefined)` is `NaN` (so a missing key is neither
        // `== 0` nor usable in arithmetic), while an explicit `null`
        // reads as `0`.
        assert!(thaw_json_as_number(missing).is_nan());
        let null_key = CString::new("n").unwrap();
        let present = parse(r#"{"n": null}"#);
        assert_eq!(
            thaw_json_as_number(thaw_json_get(present, null_key.as_ptr())),
            0.0
        );
        // A genuinely missing key now degrades to the same
        // napi-undefined sentinel a real `undefined` argument does, not
        // bare `Value::Null` -- `String(undefined)` is `"undefined"` in
        // real JS, not `""` (which is what this assertion used to check,
        // back when a missing key and an explicit `null` were
        // indistinguishable).
        assert_eq!(read_c_string(thaw_json_as_string(missing)), "undefined");

        let arr = parse("[1, 2]");
        let oob = thaw_json_index(arr, 99.0, std::ptr::null());
        assert!(thaw_json_as_number(oob).is_nan());
    }

    #[test]
    fn a_missing_key_or_index_is_distinguishable_from_an_explicit_null() {
        let value = parse(r#"{"a": 1, "n": null}"#);
        let present_null_key = CString::new("n").unwrap();
        let present_null = thaw_json_get(value, present_null_key.as_ptr());
        let missing_key = CString::new("nope").unwrap();
        let missing = thaw_json_get(value, missing_key.as_ptr());

        // An explicit `null` field stays real `null` throughout.
        assert_eq!(unsafe { thaw_json_is_null(present_null) }, 1);
        assert_eq!(unsafe { thaw_json_is_nullish(present_null) }, 1);
        assert_eq!(
            read_c_string(unsafe { thaw_json_typeof(present_null) }),
            "object"
        );

        // A genuinely-missing key must NOT read as null...
        assert_eq!(unsafe { thaw_json_is_null(missing) }, 0);
        // ...but must read as nullish (real JS: `missing == null` is
        // `true`) and as `undefined` throughout `typeof`/`String()`.
        assert_eq!(unsafe { thaw_json_is_nullish(missing) }, 1);
        assert_eq!(
            read_c_string(unsafe { thaw_json_typeof(missing) }),
            "undefined"
        );
        assert_eq!(thaw_json_as_bool(missing), 0);
        assert_eq!(read_c_string(thaw_json_as_string(missing)), "undefined");
        assert_eq!(
            read_c_string(thaw_json_console_string(missing)),
            "undefined"
        );

        // Same story for an out-of-range array index.
        let arr = parse("[1, 2]");
        let oob = thaw_json_index(arr, 99.0, std::ptr::null());
        assert_eq!(unsafe { thaw_json_is_null(oob) }, 0);
        assert_eq!(unsafe { thaw_json_is_nullish(oob) }, 1);
        assert_eq!(read_c_string(unsafe { thaw_json_typeof(oob) }), "undefined");
    }

    #[test]
    fn console_format_follows_util_format() {
        let fmt = |args: &str| read_c_string(thaw_console_format(parse(args)));
        assert_eq!(fmt(r#"["%s is %d", "a", 5]"#), "a is 5");
        assert_eq!(fmt(r#"["%j %%", {"a":1}, 2]"#), "{\"a\":1} % 2");
        assert_eq!(fmt(r#"["%s"]"#), "%s");
        assert_eq!(fmt(r#"["x", "y", [1]]"#), "x y [ 1 ]");
        assert_eq!(fmt(r#"["%i %f", "3.9px", "1.5e1x"]"#), "3 15");
    }

    #[test]
    fn stringify_round_trips() {
        let value = parse(r#"{"a": 1, "b": [true, false]}"#);
        let text = read_c_string(thaw_json_stringify(value));
        let reparsed: serde_json::Value = serde_json::from_str(&text).unwrap();
        assert_eq!(reparsed, serde_json::json!({"a": 1, "b": [true, false]}));
    }

    /// Builds the native `[len: i64][ptr: *const c_char; len]` layout
    /// `string_array` (backing `thaw_json_stringify_keys*`) expects,
    /// leaking each key's `CString` for the test's duration.
    fn encode_string_array(keys: &[&str]) -> *const u8 {
        let pointers: Vec<*const c_char> = keys
            .iter()
            .map(|key| CString::new(*key).unwrap().into_raw() as *const c_char)
            .collect();
        let mut bytes = (keys.len() as i64).to_ne_bytes().to_vec();
        for pointer in pointers {
            bytes.extend_from_slice(&(pointer as usize as u64).to_ne_bytes());
        }
        Box::leak(bytes.into_boxed_slice()).as_ptr()
    }

    #[test]
    fn graph_decode_accepts_an_array_node_with_its_standard_property_descriptors() {
        let wire = CString::new(r#"{"root":{"r":0},"nodes":[{"a":[{"v":1},{"v":2}],"p":[["0",{"v":1},7],["1",{"v":2},7],["length",{"v":2},1]]}],"leases":[],"napiLeases":[]}"#).unwrap();
        let decoded = thaw_json_graph_decode(wire.as_ptr());
        assert_eq!(thaw_json_take_graph_error(), 0);
        assert_eq!(unsafe { &*decoded }.as_array().map(Vec::len), Some(2));
        // An own property a native array cannot hold is still rejected, not dropped.
        let extra = CString::new(r#"{"root":{"r":0},"nodes":[{"a":[],"p":[["extra",{"v":1},7]]}],"leases":[],"napiLeases":[]}"#).unwrap();
        thaw_json_graph_decode(extra.as_ptr());
        assert_eq!(thaw_json_take_graph_error(), 1);
    }

    #[test]
    fn graph_encode_sends_a_branded_buffer_wrapper_as_a_bytes_node() {
        let buffer = parse(r#"{"type":"Buffer","data":[104,105]}"#);
        thaw_json_brand_wrapper(buffer);
        let wire = read_c_string(thaw_json_graph_encode(buffer));
        assert!(wire.contains(r#"{"b":[104,105]}"#), "{wire}");
        // an unbranded object of the same shape is user data and stays an object
        let plain = parse(r#"{"type":"Buffer","data":[104,105]}"#);
        let wire = read_c_string(thaw_json_graph_encode(plain));
        assert!(wire.contains(r#""o""#), "{wire}");
    }

    #[test]
    fn graph_transport_preserves_negative_zero_without_changing_public_json() {
        let value = leak(number_value(-0.0));
        let wire = thaw_json_graph_encode(value);
        assert!(read_c_string(wire).contains("\"nf\":\"-0\""));
        let decoded = thaw_json_graph_decode(wire);
        assert_eq!(thaw_json_take_graph_error(), 0);
        assert_eq!(
            unsafe { &*decoded }.as_f64().unwrap().to_bits(),
            (-0.0f64).to_bits()
        );
        let mut ordinary = Vec::new();
        write_json_value(unsafe { &*value }, &mut ordinary, None, 0);
        assert_eq!(ordinary, b"0");
        unsafe {
            thaw_json_destroy(value);
            thaw_json_destroy(decoded);
            thaw_cstring_destroy(wire.cast_mut());
        }
    }

    #[test]
    fn graph_transport_keeps_wrapper_identity_and_map_back_edges() {
        let map = thaw_json_brand_wrapper(thaw_json_object_new());
        let entries = thaw_json_array_new();
        let pair = thaw_json_array_new();
        thaw_json_array_push_string(pair, CString::new("self").unwrap().as_ptr());
        thaw_json_array_push_json(pair, map);
        thaw_json_array_push_json(entries, pair);
        thaw_json_object_set_json(
            map,
            CString::new("__thaw_map_entries__").unwrap().as_ptr(),
            entries,
        );
        let root = thaw_json_object_new();
        thaw_json_object_set_json(root, CString::new("left").unwrap().as_ptr(), map);
        thaw_json_object_set_json(root, CString::new("right").unwrap().as_ptr(), map);
        let graph: serde_json::Value =
            serde_json::from_str(&read_c_string(thaw_json_graph_encode(root))).unwrap();
        assert_eq!(graph["nodes"][0]["o"][0][1]["r"], 1);
        assert_eq!(graph["nodes"][0]["o"][1][1]["r"], 1);
        assert_eq!(graph["nodes"][1]["m"]["r"], 2);
        assert_eq!(graph["nodes"][3]["a"][1]["r"], 1);

        let ordinary = parse(r#"{"__thaw_map_entries__":[["a",1]]}"#);
        let ordinary_graph: serde_json::Value =
            serde_json::from_str(&read_c_string(thaw_json_graph_encode(ordinary))).unwrap();
        assert!(ordinary_graph["nodes"][0].get("o").is_some());
        assert!(ordinary_graph["nodes"][0].get("m").is_none());
    }

    #[test]
    fn parsed_wrapper_shaped_user_objects_remain_plain_objects() {
        let parsed = parse(r#"{"__thaw_map_entries__":[["k",1]]}"#);
        assert_eq!(
            thaw_json_has_wrapper_key(parsed, c"__thaw_map_entries__".as_ptr()),
            0
        );
        let key = parse(r#""k""#);
        let missing = thaw_json_map_or_set_get(parsed, key);
        assert_eq!(unsafe { thaw_json_is_undefined(missing) }, 1);
        assert_eq!(thaw_json_map_or_set_has(parsed, key), 0);
        let branded = thaw_json_brand_wrapper(parse(r#"{"__thaw_map_entries__":[["k",1]]}"#));
        assert_eq!(
            thaw_json_has_wrapper_key(branded, c"__thaw_map_entries__".as_ptr()),
            1
        );
        assert_eq!(thaw_json_map_or_set_has(branded, key), 1);
    }

    #[test]
    fn only_branded_dynamic_handle_placeholders_expose_handle_ids() {
        let forged = parse(r#"{"__thaw_js_handle_id__":7}"#);
        assert_eq!(unsafe { thaw_json_handle_id(forged) }, 0);
        let extra = parse(r#"{"__thaw_js_handle_id__":7,"user":true}"#);
        thaw_json_brand_wrapper(extra);
        assert_eq!(unsafe { thaw_json_handle_id(extra) }, 0);
        let placeholder = parse(r#"{"__thaw_js_handle_id__":7}"#);
        thaw_json_brand_wrapper(placeholder);
        assert_eq!(unsafe { thaw_json_handle_id(placeholder) }, 7);
    }

    #[test]
    fn graph_decode_preserves_callback_cycles_binary_and_handles() {
        let encoded = CString::new(r#"{"root":{"r":0},"nodes":[{"a":[{"r":0},{"r":1},{"r":2}]},{"b":[0,127,255]},{"hdl":7}]}"#).unwrap();
        let decoded = thaw_json_graph_decode(encoded.as_ptr());
        assert_eq!(thaw_json_take_graph_error(), 0);
        // Without HostOperations the `hdl` node decodes to a detached marker
        // that cannot be re-leased, so re-encoding the whole graph must fail
        // rather than emit a handle nobody retained.
        assert!(read_c_string(thaw_json_graph_encode(decoded)).starts_with("\u{2}TypeError:"));
        assert!(!thaw_json_take_host_error().is_null());
        let plain =
            CString::new(r#"{"root":{"r":0},"nodes":[{"a":[{"r":0},{"r":1}]},{"b":[0,127,255]}]}"#)
                .unwrap();
        let graph: serde_json::Value = serde_json::from_str(&read_c_string(
            thaw_json_graph_encode(thaw_json_graph_decode(plain.as_ptr())),
        ))
        .unwrap();
        assert_eq!(graph["nodes"][0]["a"][0]["r"], 0);
        // The decoded byte copy is a native Buffer now: it re-encodes as a store reference, not a byte array.
        let node = &graph["nodes"][1]["x"];
        assert_eq!(
            (node["l"].as_u64(), node["k"].as_u64()),
            (Some(3), Some(0)),
            "{graph}"
        );
        let (p, sl, o) = (
            node["p"].as_u64().unwrap(),
            node["sl"].as_u64().unwrap(),
            node["o"].as_u64().unwrap(),
        );
        let store = unsafe { std::slice::from_raw_parts(p as *const u8, sl as usize) };
        assert_eq!(&store[o as usize..o as usize + 3], &[0, 127, 255]);
        thaw_bytes_unpin(node["pin"].as_u64().unwrap());
        let malformed = CString::new(r#"{"root":{"r":3},"nodes":[]}"#).unwrap();
        let invalid = thaw_json_graph_decode(malformed.as_ptr());
        assert_eq!(thaw_json_take_graph_error(), 1);
        unsafe { thaw_json_destroy(invalid) };
    }

    #[test]
    fn graph_transport_preserves_cycle_alias_and_date_node_identity() {
        let root = thaw_json_object_new();
        thaw_json_object_set_json(root, CString::new("self").unwrap().as_ptr(), root);
        let date = thaw_json_brand_wrapper(parse(r#"{"timestamp":0}"#));
        thaw_json_object_set_json(root, CString::new("left").unwrap().as_ptr(), date);
        thaw_json_object_set_json(root, CString::new("right").unwrap().as_ptr(), date);
        let graph: serde_json::Value =
            serde_json::from_str(&read_c_string(thaw_json_graph_encode(root))).unwrap();
        assert_eq!(graph["root"]["r"], 0);
        assert_eq!(graph["nodes"][0]["o"][0][1]["r"], 0);
        assert_eq!(graph["nodes"][0]["o"][1][1]["r"], 1);
        assert_eq!(graph["nodes"][0]["o"][2][1]["r"], 1);
        assert_eq!(graph["nodes"][1]["d"], 0);
        assert_eq!(thaw_json_take_stringify_error(), 0);
    }

    #[test]
    fn graph_tokens_distinguish_napi_and_user_reserved_shapes() {
        NAPI_RETAINS.with(|count| count.set(0));
        NAPI_RELEASES.with(|count| count.set(0));
        thaw_json_register_napi_handle_operations(
            retain_test_napi_handle,
            release_test_napi_reference,
        );
        let source = CString::new(r#"{"root":{"r":0},"nodes":[{"a":[{"r":1},{"r":2},{"u":1},{"r":3},{"r":4},{"r":5}]},{"d":0},{"o":[["timestamp",{"v":0}]]},{"o":[["$__thaw_napi_undefined$",{"v":true}]]},{"nh":"17"},{"o":[["__thaw_napi_handle__",{"v":"17"}]]}]}"#).unwrap();
        let value = thaw_json_graph_decode(source.as_ptr());
        assert_eq!(thaw_json_take_graph_error(), 0);
        let items = unsafe { &*value }.as_array().unwrap();
        assert_eq!(thaw_json_is_date_shape(&*items[0]), 1);
        assert_eq!(thaw_json_is_date_shape(&*items[1]), 0);
        assert!(is_napi_undefined(&items[2]));
        assert!(!is_napi_undefined(&items[3]));
        let wire = thaw_json_graph_encode(value);
        let encoded: serde_json::Value = serde_json::from_str(&read_c_string(wire)).unwrap();
        assert_eq!(encoded["nodes"][1]["d"], 0);
        assert!(encoded["nodes"][2].get("o").is_some());
        assert!(encoded["nodes"][3].get("o").is_some());
        assert_eq!(encoded["nodes"][4]["nh"], "17");
        assert_eq!(encoded["napiLeases"], serde_json::json!(["119"]));
        assert_eq!(encoded["nodes"][5]["o"][0][0], "__thaw_napi_handle__");
        NAPI_RETAINS.with(|count| assert_eq!(count.get(), 2));
        thaw_json_discard_graph_wire(wire);
        unsafe { thaw_cstring_destroy(wire.cast_mut()) };
        NAPI_RELEASES.with(|count| assert_eq!(count.get(), 1));
        let cloned = unsafe { thaw_json_clone(value) };
        unsafe { thaw_json_destroy(value) };
        NAPI_RELEASES.with(|count| assert_eq!(count.get(), 1));
        unsafe { thaw_json_destroy(cloned) };
        NAPI_RELEASES.with(|count| assert_eq!(count.get(), 2));

        // A later malformed node must roll back the positive reference
        // acquired for an earlier nh node, even though no root escapes.
        let invalid =
            CString::new(r#"{"root":{"r":0},"nodes":[{"nh":"17"},{"unknown":1}]}"#).unwrap();
        let failed = thaw_json_graph_decode(invalid.as_ptr());
        assert_eq!(thaw_json_take_graph_error(), 1);
        unsafe { thaw_json_destroy(failed) };
        NAPI_RETAINS.with(|count| assert_eq!(count.get(), 3));
        NAPI_RELEASES.with(|count| assert_eq!(count.get(), 3));
    }

    #[test]
    fn parsed_timestamp_object_is_not_a_date() {
        let ordinary = parse(r#"{"timestamp":0}"#);
        assert_eq!(thaw_json_is_date_shape(ordinary), 0);
        let trusted = thaw_json_brand_wrapper(parse(r#"{"timestamp":0}"#));
        assert_eq!(thaw_json_is_date_shape(trusted), 1);
    }

    #[test]
    fn tjs_stringify_writes_dates_as_wire_nodes_and_leaves_plain_objects() {
        let root = thaw_json_object_new();
        let date = thaw_json_brand_wrapper(parse(r#"{"timestamp":86400000}"#));
        thaw_json_object_set_json(root, CString::new("when").unwrap().as_ptr(), date);
        let plain = parse(r#"{"timestamp":0}"#);
        thaw_json_object_set_json(root, CString::new("plain").unwrap().as_ptr(), plain);
        assert_eq!(
            read_c_string(thaw_json_stringify_tjs(root)),
            r#"{"when":{"__thaw_tjs_date__":86400000,"__thaw_tjs_id__":1},"plain":{"timestamp":0}}"#
        );
        // the ordinary stringifier (and a later call) is unaffected
        assert_eq!(
            read_c_string(thaw_json_stringify(root)),
            r#"{"when":{"timestamp":86400000},"plain":{"timestamp":0}}"#
        );
    }

    #[test]
    fn tjs_stringify_gives_one_identity_to_a_shared_date_and_distinct_ids_to_distinct_dates() {
        let branded = |json: &str| unsafe { (*thaw_json_brand_wrapper(parse(json))).clone() };
        let shared = branded(r#"{"timestamp":1234}"#);
        let root = Value::shared_object(Fields::from([
            (b"a".to_vec(), shared.clone()),
            (b"b".to_vec(), shared),
        ]));
        let text = read_c_string(thaw_json_stringify_tjs(leak(root.clone())));
        assert_eq!(
            text,
            r#"{"a":{"__thaw_tjs_date__":1234,"__thaw_tjs_id__":1},"b":{"__thaw_tjs_date__":1234,"__thaw_tjs_id__":1}}"#
        );
        // ids are per call: the same tree stringified again starts from 1 again
        assert_eq!(read_c_string(thaw_json_stringify_tjs(leak(root))), text);
        // two distinct Date objects with equal times get two ids
        let twins = Value::shared_object(Fields::from([
            (b"a".to_vec(), branded(r#"{"timestamp":1234}"#)),
            (b"b".to_vec(), branded(r#"{"timestamp":1234}"#)),
        ]));
        assert_eq!(
            read_c_string(thaw_json_stringify_tjs(leak(twins))),
            r#"{"a":{"__thaw_tjs_date__":1234,"__thaw_tjs_id__":1},"b":{"__thaw_tjs_date__":1234,"__thaw_tjs_id__":2}}"#
        );
    }

    #[test]
    fn tjs_stringify_writes_bigint_and_negative_zero_as_wire_nodes() {
        let root = thaw_json_object_new();
        let big = leak(Value::BigInt("12345678901234567890".into()));
        thaw_json_object_set_json(root, CString::new("big").unwrap().as_ptr(), big);
        let neg_zero = parse("-0.0");
        thaw_json_object_set_json(root, CString::new("nz").unwrap().as_ptr(), neg_zero);
        let zero = parse("0.0");
        thaw_json_object_set_json(root, CString::new("z").unwrap().as_ptr(), zero);
        assert_eq!(
            read_c_string(thaw_json_stringify_tjs(root)),
            r#"{"big":{"__thaw_tjs_bigint__":"12345678901234567890"},"nz":{"__thaw_tjs_num__":"-0"},"z":0}"#
        );
    }

    #[test]
    fn tjs_stringify_writes_non_finite_numbers_as_wire_nodes() {
        let root = thaw_json_object_new();
        for (key, number) in [
            ("nan", f64::NAN),
            ("inf", f64::INFINITY),
            ("ninf", f64::NEG_INFINITY),
        ] {
            thaw_json_object_set_json(
                root,
                CString::new(key).unwrap().as_ptr(),
                leak(napi_non_finite_value(number)),
            );
        }
        assert_eq!(
            read_c_string(thaw_json_stringify_tjs(root)),
            r#"{"nan":{"__thaw_tjs_num__":"NaN"},"inf":{"__thaw_tjs_num__":"Infinity"},"ninf":{"__thaw_tjs_num__":"-Infinity"}}"#
        );
    }

    #[test]
    fn plain_stringify_keeps_non_finite_numbers_as_null() {
        let root = thaw_json_object_new();
        thaw_json_object_set_json(
            root,
            CString::new("nan").unwrap().as_ptr(),
            leak(napi_non_finite_value(f64::NAN)),
        );
        assert_eq!(
            read_c_string(thaw_json_stringify_public(root)),
            r#"{"nan":null}"#
        );
    }

    #[test]
    fn tjs_stringify_writes_map_and_set_wrappers_as_wire_nodes() {
        let root = thaw_json_object_new();
        let map = thaw_json_brand_wrapper(parse(r#"{"__thaw_map_entries__":[["a",1]]}"#));
        thaw_json_object_set_json(root, CString::new("m").unwrap().as_ptr(), map);
        let set = thaw_json_brand_wrapper(parse(r#"{"__thaw_set_values__":[2,3]}"#));
        thaw_json_object_set_json(root, CString::new("s").unwrap().as_ptr(), set);
        assert_eq!(
            read_c_string(thaw_json_stringify_tjs(root)),
            r#"{"m":{"__thaw_tjs_map__":[["a",1]]},"s":{"__thaw_tjs_set__":[2,3]}}"#
        );
        // the ordinary stringifier keeps the sentinel shape
        assert_eq!(
            read_c_string(thaw_json_stringify(root)),
            r#"{"m":{"__thaw_map_entries__":[["a",1]]},"s":{"__thaw_set_values__":[2,3]}}"#
        );
    }

    #[test]
    fn tjs_stringify_writes_branded_buffer_wrapper_as_a_tagged_bytes_node() {
        let root = thaw_json_object_new();
        let buffer = thaw_json_brand_wrapper(parse(r#"{"type":"Buffer","data":[1,2]}"#));
        thaw_json_object_set_json(root, CString::new("b").unwrap().as_ptr(), buffer);
        let plain = parse(r#"{"type":"Buffer","data":[3]}"#);
        thaw_json_object_set_json(root, CString::new("p").unwrap().as_ptr(), plain);
        assert_eq!(
            read_c_string(thaw_json_stringify_tjs(root)),
            r#"{"b":{"__thaw_tjs_bytes__":{"k":"Buffer","data":[1,2]}},"p":{"type":"Buffer","data":[3]}}"#
        );
    }

    // Expected strings are from `node v22.23.1`: `String(Buffer.from('a'))` is "a",
    // `String(Buffer.from([0xe3,0x81,0x82]))` is "あ", `String(Buffer.alloc(0))` is "",
    // `String(Buffer.from([0xff,0x41]))` is "\u{FFFD}A", `[Buffer.from('ab')].join()` is "ab",
    // `String(new Uint8Array([1,2]))` is "1,2", and a plain `{type:'Buffer',data:[97]}` is "[object Object]".
    fn branded_buffer(data: &str) -> *mut Value {
        thaw_json_brand_wrapper(parse(&format!(r#"{{"type":"Buffer","data":{data}}}"#)))
    }

    #[test]
    fn branded_buffer_stringifies_as_its_utf8_text() {
        assert_eq!(
            read_c_string(thaw_json_as_string(branded_buffer("[97]"))),
            "a"
        );
        assert_eq!(
            read_c_string(thaw_json_as_string(branded_buffer("[227,129,130]"))),
            "\u{3042}"
        );
        assert_eq!(read_c_string(thaw_json_as_string(branded_buffer("[]"))), "");
        assert_eq!(
            read_c_string(thaw_json_as_string(branded_buffer("[255,65]"))),
            "\u{FFFD}A"
        );
    }

    // Expected strings are from `node v22.23.1` (`Object.prototype.toString.call(x)`), for the
    // Json form each value takes when it crosses into `any`.
    fn object_tag(value: *mut Value) -> String {
        read_c_string(unsafe { thaw_json_object_tag(value) })
    }

    #[test]
    fn object_tag_reads_the_brand_of_a_wrapper_crossed_into_any() {
        assert_eq!(object_tag(parse("{}")), "[object Object]");
        assert_eq!(object_tag(parse("[]")), "[object Array]");
        assert_eq!(
            object_tag(thaw_json_brand_wrapper(parse(
                r#"{"__thaw_map_entries__":[]}"#
            ))),
            "[object Map]"
        );
        assert_eq!(
            object_tag(thaw_json_brand_wrapper(parse(
                r#"{"__thaw_set_values__":[]}"#
            ))),
            "[object Set]"
        );
        assert_eq!(
            object_tag(thaw_json_brand_wrapper(parse(
                r#"{"__thaw_regexp__":{"source":"x","flags":"","lastIndex":0}}"#
            ))),
            "[object RegExp]"
        );
        assert_eq!(object_tag(branded_buffer("[1]")), "[object Uint8Array]");
    }

    #[test]
    fn object_tag_reads_a_branded_date_wrapper() {
        assert_eq!(
            object_tag(thaw_json_brand_wrapper(parse(r#"{"timestamp":0}"#))),
            "[object Date]"
        );
        assert_eq!(object_tag(parse(r#"{"timestamp":0}"#)), "[object Object]");
    }

    #[test]
    fn object_tag_ignores_unbranded_look_alikes() {
        assert_eq!(
            object_tag(parse(r#"{"__thaw_map_entries__":[]}"#)),
            "[object Object]"
        );
        assert_eq!(
            object_tag(parse(r#"{"__thaw_set_values__":[]}"#)),
            "[object Object]"
        );
        assert_eq!(
            object_tag(parse(r#"{"type":"Buffer","data":[97]}"#)),
            "[object Object]"
        );
        let mixed = thaw_json_brand_wrapper(parse(r#"{"__thaw_map_entries__":[],"x":1}"#));
        assert_eq!(object_tag(mixed), "[object Object]");
    }

    #[test]
    fn object_tag_covers_primitives_and_arrays() {
        assert_eq!(object_tag(parse("null")), "[object Null]");
        assert_eq!(object_tag(parse("1")), "[object Number]");
        assert_eq!(object_tag(parse(r#""a""#)), "[object String]");
        assert_eq!(object_tag(parse("true")), "[object Boolean]");
        assert_eq!(
            object_tag(leak(Value::BigInt("1".into()))),
            "[object BigInt]"
        );
        assert_eq!(
            object_tag(thaw_json_brand_wrapper(parse(
                r#"{"$__thaw_napi_undefined$":true}"#
            ))),
            "[object Undefined]"
        );
    }

    #[test]
    fn unbranded_buffer_shaped_object_stays_object_text() {
        let plain = parse(r#"{"type":"Buffer","data":[97]}"#);
        assert_eq!(read_c_string(thaw_json_as_string(plain)), "[object Object]");
    }

    #[test]
    fn array_join_of_branded_buffer_and_typed_array_keeps_join_semantics() {
        let array = thaw_json_array_new();
        thaw_json_array_push_json(array, branded_buffer("[97,98]"));
        assert_eq!(read_c_string(thaw_json_as_string(array)), "ab");

        let numbers = parse("[1,2]");
        assert_eq!(read_c_string(thaw_json_as_string(numbers)), "1,2");
    }

    #[test]
    fn tjs_stringify_keeps_typed_host_values_as_live_handles() {
        std::thread::spawn(|| {
            extern "C" fn query(handle: u64, operation: u8) -> HostTextResult {
                let value: &[u8] = match (handle, operation) {
                    (7, 29) => b"1",
                    (8, 29) => b"0",
                    (7 | 8, 8) => b"{\"0\":0,\"1\":0}",
                    // Date, array, callable and other probes answer "no"
                    _ => b"0",
                };
                HostTextResult {
                    value: thaw_arena::owned_string(value),
                    error: std::ptr::null(),
                }
            }
            HOST_OPERATIONS.with(|slot| {
                slot.set(Some(HostOperations {
                    retain: host_array_test_retain,
                    release: host_array_test_release,
                    get: host_array_test_get,
                    query,
                    date_set: unused_typed_scope_date,
                    set: unused_typed_scope_set,
                    predicate: unused_typed_scope_predicate,
                    enumerate: unused_typed_scope_text,
                }))
            });
            let live = leak(Value::Host(Rc::new(HostLease {
                handle: 7,
                release: host_array_test_release,
                error_frame: Default::default(),
            })));
            let copied = leak(Value::Host(Rc::new(HostLease {
                handle: 8,
                release: host_array_test_release,
                error_frame: Default::default(),
            })));
            let root = thaw_json_object_new();
            thaw_json_object_set_json(root, CString::new("live").unwrap().as_ptr(), live);
            thaw_json_object_set_json(root, CString::new("copied").unwrap().as_ptr(), copied);
            // the tjs argument form keeps every live lease as a handle (a copyable one too, not only typed hosts)
            assert_eq!(
                read_c_string(thaw_json_stringify_tjs(root)),
                r#"{"live":{"__thaw_tjs_handle__":7},"copied":{"__thaw_tjs_handle__":8}}"#
            );
            // the ordinary stringifier (op 8 for both) is unaffected
            assert_eq!(
                read_c_string(thaw_json_stringify(root)),
                r#"{"live":{"0":0,"1":0},"copied":{"0":0,"1":0}}"#
            );
        })
        .join()
        .unwrap();
    }

    #[test]
    fn stringify_tjs_sends_a_live_plain_host_as_a_handle_marker() {
        std::thread::spawn(|| {
            // op 30 (plain object or array) answers "1" only for handle 9; handle 7 is a copyable Host
            extern "C" fn query(handle: u64, operation: u8) -> HostTextResult {
                let value: &[u8] = match (handle, operation) {
                    (9, 30) => b"1",
                    (7 | 9, 8) => b"{\"a\":1}",
                    _ => b"0",
                };
                HostTextResult {
                    value: thaw_arena::owned_string(value),
                    error: std::ptr::null(),
                }
            }
            HOST_OPERATIONS.with(|slot| {
                slot.set(Some(HostOperations {
                    retain: host_array_test_retain,
                    release: host_array_test_release,
                    get: host_array_test_get,
                    query,
                    date_set: unused_typed_scope_date,
                    set: unused_typed_scope_set,
                    predicate: unused_typed_scope_predicate,
                    enumerate: unused_typed_scope_text,
                }))
            });
            let plain = leak(Value::Host(Rc::new(HostLease {
                handle: 9,
                release: host_array_test_release,
                error_frame: Default::default(),
            })));
            let copied = leak(Value::Host(Rc::new(HostLease {
                handle: 7,
                release: host_array_test_release,
                error_frame: Default::default(),
            })));
            let root = thaw_json_object_new();
            thaw_json_object_set_json(root, CString::new("plain").unwrap().as_ptr(), plain);
            thaw_json_object_set_json(root, CString::new("copied").unwrap().as_ptr(), copied);
            // every live lease is a marker now, including the copyable handle 7 (op 30 answers "0")
            assert_eq!(
                read_c_string(thaw_json_stringify_tjs(root)),
                r#"{"plain":{"__thaw_tjs_handle__":9},"copied":{"__thaw_tjs_handle__":7}}"#
            );
            // the ordinary stringifier does not ask op 30 at all
            assert_eq!(
                read_c_string(thaw_json_stringify(root)),
                r#"{"plain":{"a":1},"copied":{"a":1}}"#
            );
        })
        .join()
        .unwrap();
    }

    /// A `Math` namespace held by the host: an ordinary object (op 0 "object") whose `String()` is
    /// `[object Math]` (op 3, JSON text) and that has no own enumerable keys.
    extern "C" fn math_namespace_query(_: u64, operation: u8) -> HostTextResult {
        let value: &[u8] = match operation {
            0 => b"object",
            3 => b"\"[object Math]\"",
            _ => b"0",
        };
        HostTextResult {
            value: thaw_arena::owned_string(value),
            error: std::ptr::null(),
        }
    }

    extern "C" fn math_namespace_enumerate(_: u64, _: u8) -> HostTextResult {
        HostTextResult {
            value: thaw_arena::owned_string(br#"{"root":{"r":0},"nodes":[{"a":[]}]}"#),
            error: std::ptr::null(),
        }
    }

    fn install_math_namespace_host() {
        HOST_OPERATIONS.with(|slot| {
            slot.set(Some(HostOperations {
                retain: host_array_test_retain,
                release: host_array_test_release,
                get: host_array_test_get,
                query: math_namespace_query,
                date_set: unused_typed_scope_date,
                set: unused_typed_scope_set,
                predicate: unused_typed_scope_predicate,
                enumerate: math_namespace_enumerate,
            }))
        });
    }

    #[test]
    fn host_lease_inside_an_array_or_object_inspects_as_its_host_namespace() {
        std::thread::spawn(|| {
            install_math_namespace_host();
            let lease = || {
                leak(Value::Host(Rc::new(HostLease {
                    handle: 21,
                    release: host_array_test_release,
                    error_frame: Default::default(),
                })))
            };
            let array = thaw_json_array_new();
            thaw_json_array_push_json(array, lease());
            assert_eq!(
                read_c_string(unsafe { thaw_json_inspect(array) }),
                "[ Object [Math] {} ]"
            );
            let object = thaw_json_object_new();
            thaw_json_object_set_json(object, CString::new("k").unwrap().as_ptr(), lease());
            assert_eq!(
                read_c_string(unsafe { thaw_json_inspect(object) }),
                "{ k: Object [Math] {} }"
            );
        })
        .join()
        .unwrap();
    }

    #[test]
    fn host_lease_string_conversion_is_the_host_string_query() {
        std::thread::spawn(|| {
            install_math_namespace_host();
            let lease = leak(Value::Host(Rc::new(HostLease {
                handle: 21,
                release: host_array_test_release,
                error_frame: Default::default(),
            })));
            assert_eq!(read_c_string(thaw_json_as_string(lease)), "[object Math]");
        })
        .join()
        .unwrap();
    }

    #[test]
    fn graph_regexp_last_index_keeps_nonfinite_number_kind() {
        for name in ["NaN", "Infinity", "-Infinity"] {
            let source = CString::new(format!(
                r#"{{"root":{{"r":0}},"nodes":[{{"re":["x","g","{name}"]}}]}}"#
            ))
            .unwrap();
            let decoded = thaw_json_graph_decode(source.as_ptr());
            assert_eq!(thaw_json_take_graph_error(), 0);
            let last_index = regexp_wrapper_property(unsafe { &*decoded }, "lastIndex").unwrap();
            assert_eq!(
                unsafe { CStr::from_ptr(thaw_json_typeof(&last_index)) }
                    .to_str()
                    .unwrap(),
                "number"
            );
            let encoded: serde_json::Value =
                serde_json::from_str(&read_c_string(thaw_json_graph_encode(decoded))).unwrap();
            assert_eq!(encoded["nodes"][0]["re"][2], name);
        }
    }

    #[test]
    fn stringify_rejects_only_ancestor_cycles_and_resets_error() {
        let object = thaw_json_object_new();
        thaw_json_object_set_number(object, CString::new("value").unwrap().as_ptr(), 1.0);
        thaw_json_object_set_json(object, CString::new("self").unwrap().as_ptr(), object);
        assert_eq!(
            read_c_string(thaw_json_stringify_public(object)),
            "\u{1}TypeError\u{1}Converting circular structure to JSON\n    --> starting at object with constructor 'Object'\n    --- property 'self' closes the circle"
        );
        assert_eq!(thaw_json_take_stringify_error(), 1);
        assert_eq!(thaw_json_take_stringify_error(), 0);

        // The selected property list excludes the back edge.
        let keys = encode_string_array(&["value"]);
        assert_eq!(
            read_c_string(thaw_json_stringify_keys(object, keys, std::ptr::null())),
            r#"{"value":1}"#
        );
        assert_eq!(thaw_json_take_stringify_error(), 0);

        let child = thaw_json_object_new();
        thaw_json_object_set_number(child, CString::new("n").unwrap().as_ptr(), 2.0);
        let shared = thaw_json_object_new();
        thaw_json_object_set_json(shared, CString::new("left").unwrap().as_ptr(), child);
        thaw_json_object_set_json(shared, CString::new("right").unwrap().as_ptr(), child);
        assert_eq!(
            read_c_string(thaw_json_stringify_public(shared)),
            r#"{"left":{"n":2},"right":{"n":2}}"#
        );
        assert_eq!(thaw_json_take_stringify_error(), 0);
    }

    #[test]
    fn stringify_cyclic_array_and_spaced_replacer_report_type_error() {
        let array = thaw_json_array_new();
        thaw_json_array_push_json(array, array);
        assert_eq!(
            read_c_string(thaw_json_stringify_number_space(array, 2.0)),
            "\u{1}TypeError\u{1}Converting circular structure to JSON\n    --> starting at object with constructor 'Array'\n    --- index 0 closes the circle"
        );
        assert_eq!(thaw_json_take_stringify_error(), 1);

        let object = thaw_json_object_new();
        thaw_json_object_set_json(object, CString::new("self").unwrap().as_ptr(), object);
        let keys = encode_string_array(&["self"]);
        assert_eq!(
            read_c_string(thaw_json_stringify_keys_string_space(
                object,
                keys,
                std::ptr::null(),
                CString::new("  ").unwrap().as_ptr()
            )),
            "\u{1}TypeError\u{1}Converting circular structure to JSON\n    --> starting at object with constructor 'Object'\n    --- property 'self' closes the circle"
        );
        assert_eq!(thaw_json_take_stringify_error(), 1);
    }

    /// User-facing `JSON.stringify` (the `_public` entry points) matches
    /// real JS's own object-vs-array asymmetry for a nested genuinely
    /// `undefined` value (here, a real napi-undefined sentinel obtained
    /// exactly the way a missing key produces one): an object field
    /// holding it is omitted entirely, an array element holding it comes
    /// back as `null` -- at any nesting depth, and unaffected by whether
    /// a `keys`/`indent` filter is also in play. The *plain*
    /// `thaw_json_stringify` (no `_public` suffix, still used internally
    /// for argument/result marshaling) must keep leaking the sentinel's
    /// raw JSON shape completely unchanged -- that's the whole reason
    /// the two functions are split apart in the first place.
    #[test]
    fn public_stringify_omits_or_nulls_a_nested_undefined_sentinel() {
        let empty = parse("{}");
        let missing_key = CString::new("nope").unwrap();
        let sentinel = thaw_json_get(empty, missing_key.as_ptr());

        let object = thaw_json_object_new();
        thaw_json_object_set_number(object, CString::new("a").unwrap().as_ptr(), 1.0);
        thaw_json_object_set_json(object, CString::new("b").unwrap().as_ptr(), sentinel);
        thaw_json_object_set_number(object, CString::new("c").unwrap().as_ptr(), 3.0);

        assert_eq!(
            read_c_string(thaw_json_stringify_public(object)),
            r#"{"a":1,"c":3}"#
        );
        assert_eq!(
            read_c_string(thaw_json_stringify_number_space(object, 2.0)),
            "{\n  \"a\": 1,\n  \"c\": 3\n}"
        );
        let key_array = encode_string_array(&["a", "b", "c"]);
        assert_eq!(
            read_c_string(thaw_json_stringify_keys(
                object,
                key_array,
                std::ptr::null()
            )),
            r#"{"a":1,"c":3}"#
        );

        // The plain (non-`_public`) function is completely unaffected --
        // it still leaks the sentinel's own raw shape, exactly as
        // before this fix, since internal marshaling relies on that.
        assert_eq!(
            read_c_string(thaw_json_stringify(object)),
            r#"{"a":1,"b":{"$__thaw_napi_undefined$":true},"c":3}"#
        );

        let array = thaw_json_array_new();
        thaw_json_array_push_number(array, 1.0);
        thaw_json_array_push_json(array, sentinel);
        thaw_json_array_push_number(array, 3.0);
        assert_eq!(
            read_c_string(thaw_json_stringify_public(array)),
            "[1,null,3]"
        );
        assert_eq!(
            read_c_string(thaw_json_stringify(array)),
            r#"[1,{"$__thaw_napi_undefined$":true},3]"#
        );

        // Nested two levels deep, still correctly omitted.
        let outer = thaw_json_object_new();
        let inner = thaw_json_object_new();
        thaw_json_object_set_number(inner, CString::new("y").unwrap().as_ptr(), 2.0);
        thaw_json_object_set_json(inner, CString::new("x").unwrap().as_ptr(), sentinel);
        thaw_json_object_set_json(outer, CString::new("nested").unwrap().as_ptr(), inner);
        assert_eq!(
            read_c_string(thaw_json_stringify_public(outer)),
            r#"{"nested":{"y":2}}"#
        );
    }

    /// `JSON.stringify(x)` where `x` *itself* -- the top-level argument,
    /// not a nested field/element -- is the napi-undefined sentinel:
    /// every `_public` entry point now returns the string `"undefined"`
    /// (a documented approximation of real JS's actual `undefined`
    /// return value, which doesn't fit this always-a-string ABI --
    /// see `top_level_undefined_string`'s own doc comment) instead of
    /// leaking the sentinel's raw JSON shape (`{"$__thaw_napi_undefined
    /// $":true}"`, confirmed as the pre-fix behavior below via the
    /// still-unaffected plain `thaw_json_stringify`).
    #[test]
    fn public_stringify_of_a_bare_top_level_undefined_sentinel_returns_the_string_undefined() {
        let empty = parse("{}");
        let missing_key = CString::new("nope").unwrap();
        let sentinel = thaw_json_get(empty, missing_key.as_ptr());

        assert_eq!(
            read_c_string(thaw_json_stringify_public(sentinel)),
            "undefined"
        );
        assert_eq!(
            read_c_string(thaw_json_stringify_number_space(sentinel, 2.0)),
            "undefined"
        );
        assert_eq!(
            read_c_string(thaw_json_stringify_string_space(
                sentinel,
                CString::new("  ").unwrap().as_ptr()
            )),
            "undefined"
        );
        let key_array = encode_string_array(&["a"]);
        assert_eq!(
            read_c_string(thaw_json_stringify_keys(
                sentinel,
                key_array,
                std::ptr::null()
            )),
            "undefined"
        );
        assert_eq!(
            read_c_string(thaw_json_stringify_keys_number_space(
                sentinel,
                key_array,
                std::ptr::null(),
                2.0
            )),
            "undefined"
        );

        // The plain (non-`_public`) function stays unaffected -- this
        // confirms the sentinel's raw shape is exactly what would
        // otherwise leak through here.
        assert_eq!(
            read_c_string(thaw_json_stringify(sentinel)),
            r#"{"$__thaw_napi_undefined$":true}"#
        );
    }

    #[test]
    fn invalid_json_parses_as_null_instead_of_crashing() {
        let value = parse("{not valid json");
        assert_eq!(read_c_string(thaw_json_stringify(value)), "null");
    }

    #[test]
    fn constructs_dynamic_call_arrays_and_objects() {
        let arguments = thaw_json_array_new();
        thaw_json_array_push_number(arguments, 42.0);
        let text = CString::new("thaw").unwrap();
        thaw_json_array_push_string(arguments, text.as_ptr());
        thaw_json_array_push_bool(arguments, 1);
        assert_eq!(
            read_c_string(thaw_json_stringify(arguments)),
            r#"[42,"thaw",true]"#
        );

        let object = thaw_json_object_new();
        let answer = CString::new("answer").unwrap();
        thaw_json_object_set_number(object, answer.as_ptr(), 42.0);
        let nested = CString::new("arguments").unwrap();
        thaw_json_object_set_json(object, nested.as_ptr(), arguments);
        let decoded: serde_json::Value =
            serde_json::from_str(&read_c_string(thaw_json_stringify(object))).unwrap();
        assert_eq!(
            decoded,
            serde_json::json!({"answer": 42, "arguments": [42, "thaw", true]})
        );
    }

    #[test]
    fn converts_number_arrays_between_json_and_native_layout() {
        let value = parse("[1.5, 2, false]");
        let native = thaw_json_to_number_array(value);
        assert!(!native.is_null());
        unsafe {
            assert_eq!((native as *const i64).read(), 3);
            assert_eq!((native.add(8) as *const f64).read(), 1.5);
            assert_eq!((native.add(16) as *const f64).read(), 2.0);
            assert_eq!((native.add(24) as *const f64).read(), 0.0);
        }

        let round_trip = thaw_json_from_number_array(native);
        assert_eq!(read_c_string(thaw_json_stringify(round_trip)), "[1.5,2,0]");
    }

    #[test]
    fn dynamic_number_and_key_semantics() {
        let negative_zero = leak(number_value(-0.0));
        assert_eq!(unsafe { thaw_json_is_object_like(negative_zero) }, 0);
        assert_eq!(unsafe { thaw_json_is_object_like(parse("[]")) }, 1);
        assert_eq!(unsafe { thaw_json_is_object_like(parse("{}")) }, 1);
        assert_eq!(
            thaw_json_as_number(negative_zero).to_bits(),
            (-0.0f64).to_bits()
        );
        assert_eq!(
            unsafe { thaw_json_object_is_number(negative_zero, -0.0) },
            1
        );
        assert!(thaw_json_as_number(parse("[true]")).is_nan());
        assert!(thaw_json_as_number(parse("{}")).is_nan());
        assert_eq!(thaw_json_as_bool(leak(number_value(f64::NAN))), 0);
        assert_eq!(
            unsafe {
                thaw_json_same_value_zero(
                    leak(number_value(f64::NAN)),
                    leak(number_value(f64::NAN)),
                )
            },
            1
        );
        let surrogate = parse(r#""\ud800""#);
        assert_eq!(unsafe { thaw_json_strict_equal(surrogate, surrogate) }, 1);
    }

    extern "C" fn no_release(_handle: u64) -> u8 {
        1
    }

    fn marker_value(id: u64) -> *mut Value {
        parse(&format!(r#"{{"__thaw_tjs_handle__": {id}}}"#))
    }

    fn lease_value(id: u64) -> *mut Value {
        leak(Value::Host(Rc::new(HostLease {
            handle: id,
            release: no_release,
            error_frame: Default::default(),
        })))
    }

    #[test]
    fn handle_markers_and_leases_compare_by_id() {
        let (a, same_id, other_id) = (marker_value(7), marker_value(7), marker_value(8));
        let (lease7, lease8) = (lease_value(7), lease_value(8));
        let strict = |x, y| unsafe { thaw_json_strict_equal(x, y) };
        let object_is = |x, y| unsafe { thaw_json_object_is(x, y) };
        let zero = |x, y| unsafe { thaw_json_same_value_zero(x, y) };
        // marker == marker and marker == lease with the same id; different ids stay unequal
        assert_eq!(strict(a, same_id), 1);
        assert_eq!(strict(a, lease7), 1);
        assert_eq!(strict(lease7, a), 1);
        assert_eq!(strict(a, other_id), 0);
        assert_eq!(strict(a, lease8), 0);
        assert_eq!(object_is(a, same_id), 1);
        assert_eq!(object_is(a, lease7), 1);
        assert_eq!(object_is(a, other_id), 0);
        assert_eq!(object_is(a, lease8), 0);
        assert_eq!(zero(a, same_id), 1);
        assert_eq!(zero(a, lease7), 1);
        assert_eq!(zero(a, other_id), 0);
        assert_eq!(zero(a, lease8), 0);
        // a marker-shaped object with another key is ordinary data, not a handle
        let extra = parse(r#"{"__thaw_tjs_handle__": 7, "x": 1}"#);
        assert_eq!(strict(a, extra), 0);
        assert_eq!(object_is(a, extra), 0);
        assert_eq!(zero(a, extra), 0);
        // the Map/Set hash of a marker is the scalar bucket, so equal keys hash alike
        assert_eq!(unsafe { thaw_json_identity_key(a) }, unsafe {
            thaw_json_identity_key(same_id)
        });
    }

    #[test]
    fn handle_identity_drives_includes_and_index_of_style_scans() {
        // `Array.prototype.includes` / `indexOf` over an `any[]` compare each element with
        // thaw_json_strict_equal (indexOf) or thaw_json_same_value_zero (includes).
        let elements = [marker_value(3), lease_value(4), marker_value(5)];
        let index_of = |key| {
            elements
                .iter()
                .position(|e| unsafe { thaw_json_strict_equal(*e, key) } != 0)
        };
        assert_eq!(index_of(lease_value(4)), Some(1));
        assert_eq!(index_of(marker_value(5)), Some(2));
        assert_eq!(index_of(marker_value(6)), None);
        let includes = |key| {
            elements
                .iter()
                .any(|e| unsafe { thaw_json_same_value_zero(*e, key) } != 0)
        };
        assert!(includes(marker_value(3)));
        assert!(includes(lease_value(4)));
        assert!(!includes(lease_value(9)));
    }

    #[test]
    fn array_hole_mask_marks_only_the_holes() {
        let array = thaw_json_array_new();
        thaw_json_array_push_hole(array);
        thaw_json_array_push_number(array, 5.0);
        let mask = unsafe { thaw_json_array_hole_mask(array) };
        assert!(!mask.is_null());
        let bytes = unsafe { std::slice::from_raw_parts(mask.add(8), 2) };
        assert_eq!(bytes, [0, 1]);
        let dense = thaw_json_array_new();
        thaw_json_array_push_number(dense, 1.0);
        assert!(unsafe { thaw_json_array_hole_mask(dense) }.is_null());
    }

    #[test]
    fn thaw_js_argument_wire_keeps_array_holes() {
        let inner = thaw_json_array_new();
        thaw_json_array_push_hole(inner);
        thaw_json_array_push_number(inner, 5.0);
        let args = thaw_json_array_new();
        thaw_json_array_push_json(args, inner);
        unsafe { thaw_json_destroy(inner) };
        assert_eq!(
            read_c_string(thaw_json_stringify_tjs(args)),
            r#"[[{"__thaw_tjs_hole__":1},5]]"#
        );
    }

    #[test]
    fn dynamic_array_holes_and_string_sources() {
        let array = parse("[1,2]");
        let zero = c"0".as_ptr();
        assert_eq!(thaw_json_object_delete(array, zero), 1);
        assert_eq!(unsafe { thaw_json_has_own(array, zero) }, 0);
        assert_eq!(
            unsafe { thaw_json_is_undefined(thaw_json_get(array, zero)) },
            1
        );
        assert_eq!(thaw_json_array_length(array), 2);
        assert_eq!(unsafe { (thaw_json_keys(array) as *const i64).read() }, 1);

        let target = thaw_json_object_new();
        let source = parse(r#""ab""#);
        unsafe { thaw_json_object_assign(target, source) };
        assert_eq!(
            read_c_string(thaw_json_stringify(target)),
            r#"{"0":"a","1":"b"}"#
        );
    }

    #[test]
    fn array_rest_slice_materializes_holes_as_undefined() {
        let source = parse("[1,2,3]");
        assert_eq!(thaw_json_object_delete(source, c"0".as_ptr()), 1);

        let rest = thaw_json_array_slice(source, 0);
        let Some(Value::Array(items)) = (unsafe { rest.as_ref() }) else {
            panic!("array rest slice should return an array");
        };
        assert_eq!(shared_array_ref(items).len(), 3);
        assert!((0..3).all(|index| array_has_index(items, index)));
        assert_eq!(
            unsafe { thaw_json_is_undefined(thaw_json_get(rest, c"0".as_ptr())) },
            1
        );
        assert_eq!(unsafe { thaw_json_keys(rest).cast::<i64>().read() }, 3);

        unsafe {
            thaw_json_destroy(source);
            thaw_json_destroy(rest);
        }
    }

    #[test]
    fn json_parse_rejects_trailing_text_and_entries_have_full_handles() {
        let trailing = parse("1 2");
        assert_eq!(thaw_json_take_parse_error(), 1);
        assert_eq!(read_c_string(thaw_json_stringify(trailing)), "null");

        let entries = unsafe { thaw_json_entries(parse(r#"{"a":1}"#)) };
        let handle = unsafe { (entries.add(8) as *const *mut u8).read() };
        assert!(!handle.is_null());
        assert!(unsafe { (handle.add(8) as *const *const u8).read() }.is_null());
    }

    #[test]
    fn from_entries_rejects_absent_outer_slot() {
        // Both ABI headers are read as aligned 64-bit integers. The first
        // presence byte after the header is zero, so slot 0 is absent.
        let entries = [1_u64, 0];
        let presence = [1_u64, 0];
        let result = unsafe {
            thaw_json_object_from_number_entries(
                entries.as_ptr().cast::<u8>(),
                presence.as_ptr().cast::<u8>(),
            )
        };
        assert_eq!(thaw_json_take_from_entries_error(), 1);
        assert_eq!(thaw_json_take_from_entries_error(), 0);
        assert_eq!(read_c_string(thaw_json_stringify(result)), "{}");
        unsafe { thaw_json_destroy(result) };
    }

    #[test]
    fn array_prototype_record_answers_named_property_reads() {
        let array = parse("[\"a12\",\"12\"]");
        let prototype = parse(r#"{"groups":{"id":"12"},"index":1,"input":"a12"}"#);
        unsafe { thaw_json_set_prototype(array, prototype) };
        assert_eq!(thaw_json_take_prototype_error(), 0);
        assert_eq!(
            read_c_string(thaw_json_stringify(thaw_json_get(
                array,
                c"groups".as_ptr()
            ))),
            r#"{"id":"12"}"#
        );
        assert_eq!(
            read_c_string(thaw_json_stringify(thaw_json_get(array, c"index".as_ptr()))),
            "1"
        );
        assert_eq!(
            read_c_string(thaw_json_stringify(thaw_json_get(
                array,
                c"length".as_ptr()
            ))),
            "2"
        );
    }

    #[test]
    fn prototype_cycle_is_rejected_and_metadata_lives_until_last_alias() {
        let object = parse("{}");
        let alias = leak(unsafe { &*object }.clone());
        let prototype = parse(r#"{"inherited":1}"#);
        let key = object_identity_key(unsafe { &*object }).unwrap();
        unsafe { thaw_json_set_prototype(object, prototype) };
        assert_eq!(thaw_json_take_prototype_error(), 0);
        unsafe { thaw_json_set_prototype(prototype, object) };
        assert_eq!(thaw_json_take_prototype_error(), 1);
        assert!(PROTOTYPES.with(|table| table.borrow().contains_key(&key)));
        unsafe { thaw_json_destroy(object) };
        assert!(PROTOTYPES.with(|table| table.borrow().contains_key(&key)));
        unsafe { thaw_json_destroy(alias) };
        assert!(!PROTOTYPES.with(|table| table.borrow().contains_key(&key)));
        unsafe { thaw_json_destroy(prototype) };
    }

    #[test]
    fn destroy_releases_isolated_cycle_but_preserves_external_alias() {
        let object = Value::shared_object(Fields::new());
        let Value::Object(fields) = &object else {
            unreachable!()
        };
        let weak = Rc::downgrade(fields);
        shared_object_ref_mut(fields).insert(b"self".to_vec(), (object.clone()).into());
        let first = leak(object.clone());
        let second = leak(object);
        unsafe { thaw_json_destroy(first) };
        assert!(weak.upgrade().is_some());
        let self_value = thaw_json_get(second, c"self".as_ptr());
        assert_eq!(unsafe { thaw_json_strict_equal(second, self_value) }, 1);
        unsafe {
            thaw_json_destroy(self_value);
            thaw_json_destroy(second)
        };
        assert!(weak.upgrade().is_none());
    }

    #[test]
    fn destroy_retains_prototype_child_alias_then_releases_host_once() {
        HOST_RELEASES.with(|count| count.set(0));
        let parent = Value::shared_object(Fields::new());
        let child = Value::shared_object(Fields::new());
        let Value::Object(parent_fields) = &parent else {
            unreachable!()
        };
        let Value::Object(child_fields) = &child else {
            unreachable!()
        };
        let parent_weak = Rc::downgrade(parent_fields);
        let child_weak = Rc::downgrade(child_fields);
        shared_object_ref_mut(child_fields).insert(b"parent".to_vec(), (parent.clone()).into());
        shared_object_ref_mut(child_fields).insert(
            b"host".to_vec(),
            (Value::Host(Rc::new(HostLease {
                handle: 47,
                release: count_host_release,
                error_frame: Default::default(),
            })))
            .into(),
        );
        let parent = leak(parent);
        let child = leak(child);
        unsafe { thaw_json_set_prototype(parent, child) };
        assert_eq!(thaw_json_take_prototype_error(), 0);
        unsafe { thaw_json_destroy(parent) };
        HOST_RELEASES.with(|count| assert_eq!(count.get(), 0));
        assert!(parent_weak.upgrade().is_some());
        assert!(child_weak.upgrade().is_some());
        unsafe { thaw_json_destroy(child) };
        HOST_RELEASES.with(|count| assert_eq!(count.get(), 1));
        assert!(parent_weak.upgrade().is_none());
        assert!(child_weak.upgrade().is_none());
    }

    #[test]
    fn host_release_reenters_destroy_without_temporary_graph_aliases() {
        HOST_RELEASES.with(|count| count.set(0));
        let outer = Value::shared_object(Fields::new());
        let nested = Value::shared_object(Fields::new());
        let Value::Object(outer_fields) = &outer else {
            unreachable!()
        };
        let Value::Object(nested_fields) = &nested else {
            unreachable!()
        };
        let outer_weak = Rc::downgrade(outer_fields);
        let nested_weak = Rc::downgrade(nested_fields);
        shared_object_ref_mut(nested_fields).insert(b"self".to_vec(), (nested.clone()).into());
        shared_object_ref_mut(outer_fields).insert(b"self".to_vec(), (outer.clone()).into());
        shared_object_ref_mut(outer_fields).insert(b"nested".to_vec(), (nested.clone()).into());
        shared_object_ref_mut(outer_fields).insert(
            b"host".to_vec(),
            (Value::Host(Rc::new(HostLease {
                handle: 48,
                release: release_and_destroy_nested,
                error_frame: Default::default(),
            })))
            .into(),
        );
        let outer = leak(outer);
        let nested = leak(nested);
        NESTED_DESTROY.with(|slot| slot.set(nested));
        unsafe { thaw_json_destroy(outer) };
        HOST_RELEASES.with(|count| assert_eq!(count.get(), 1));
        NESTED_DESTROY.with(|slot| assert!(slot.get().is_null()));
        assert!(outer_weak.upgrade().is_none());
        assert!(nested_weak.upgrade().is_none());
    }

    #[test]
    fn host_error_text_keeps_embedded_nul() {
        set_host_error("before\0after".to_string());
        let text = thaw_json_take_host_error();
        assert_eq!(unsafe { CStr::from_ptr(text) }.to_bytes(), b"before\0after");
        unsafe { thaw_cstring_destroy(text.cast_mut()) };
        assert!(thaw_json_take_host_error().is_null());
    }

    #[test]
    fn jit_dictionary_callbacks_preserve_presence_and_typed_failures() {
        unsafe extern "C" {
            fn thaw_object_set_state(object: *const u8, operation: u8) -> bool;
        }
        let object = parse(r#"{"first":1}"#);
        let mut present = 1;
        let mut error = std::ptr::null();
        let missing =
            thaw_jit_dictionary_get(0, object, c"missing".as_ptr(), &mut present, &mut error);
        assert!(missing.is_nan());
        assert_eq!(present, 0);
        assert!(error.is_null());
        present = 1;
        let null_value = parse(r#"{"x":null}"#);
        thaw_jit_dictionary_get(0, null_value, c"x".as_ptr(), &mut present, &mut error);
        assert_eq!(present, 2);

        let sealed = parse(r#"{"first":1}"#);
        assert!(unsafe { thaw_object_set_state(thaw_json_state_key(sealed), 2) });
        let source = parse(r#"{"first":9,"new":10}"#);
        unsafe { thaw_jit_dictionary_query(11, sealed, source.cast(), &mut error) };
        assert!(read_c_string(error).starts_with("\u{1}TypeError\u{1}"));
        assert_eq!(
            thaw_json_as_number(thaw_json_get(sealed, c"first".as_ptr())),
            9.0
        );
        assert_eq!(unsafe { thaw_json_has_own(sealed, c"new".as_ptr()) }, 0);

        error = std::ptr::null();
        assert_eq!(
            thaw_jit_dictionary_mutate(3, sealed, c"first".as_ptr(), 0.0, &mut error),
            0.0
        );
        assert!(error.is_null());
        assert_eq!(
            thaw_jit_dictionary_mutate(4, sealed, c"first".as_ptr(), 0.0, &mut error),
            1.0
        );
        assert!(read_c_string(error).starts_with("\u{1}TypeError\u{1}"));

        error = std::ptr::null();
        let null_receiver = parse("null");
        unsafe { thaw_jit_dictionary_query(1, null_receiver, std::ptr::null(), &mut error) };
        assert!(read_c_string(error).starts_with("\u{1}TypeError\u{1}"));
        for operation in [0, 23] {
            error = std::ptr::null();
            unsafe {
                thaw_jit_dictionary_query(operation, null_receiver, c"x".as_ptr(), &mut error)
            };
            assert!(read_c_string(error).starts_with("\u{1}TypeError\u{1}"));
        }
        error = std::ptr::null();
        thaw_jit_dictionary_mutate(4, null_receiver, c"x".as_ptr(), 0.0, &mut error);
        assert!(read_c_string(error).starts_with("\u{1}TypeError\u{1}"));

        let entries = [1_u64, 0];
        let presence = [1_u64, 0];
        let handle = [entries.as_ptr() as u64, presence.as_ptr() as u64];
        error = std::ptr::null();
        let result = unsafe {
            thaw_jit_dictionary_query(
                8,
                handle.as_ptr().cast_mut().cast(),
                std::ptr::null(),
                &mut error,
            )
        };
        assert!(read_c_string(error).starts_with("\u{1}TypeError\u{1}"));
        unsafe { thaw_json_destroy(result.to_bits() as usize as *mut Value) };
        unsafe { thaw_json_destroy(object) };
        unsafe { thaw_json_destroy(null_value) };
        unsafe { thaw_json_destroy(null_receiver) };
        unsafe { thaw_json_destroy(sealed) };
        unsafe { thaw_json_destroy(source) };
    }

    #[test]
    fn bigint_receiver_graph_uses_exact_decimal_and_public_stringify_errors() {
        let value = thaw_json_receiver_bigint(9_007_199_254_740_993);
        assert_eq!(
            read_c_string(thaw_json_graph_encode(value)),
            r#"{"root":{"bi":"9007199254740993"},"nodes":[],"leases":[],"napiLeases":[]}"#
        );
        let graph = CString::new(r#"{"root":{"bi":"-18446744073709551617"},"nodes":[]}"#).unwrap();
        let decoded = thaw_json_graph_decode(graph.as_ptr());
        assert_eq!(
            read_c_string(thaw_json_as_string(decoded)),
            "-18446744073709551617"
        );
        assert_eq!(
            unsafe { CStr::from_ptr(thaw_json_typeof(decoded)) }.to_bytes(),
            b"bigint"
        );
        let _ = thaw_json_stringify_public(decoded);
        assert_eq!(
            read_c_string(thaw_json_take_host_error()),
            "\u{1}TypeError\u{1}Do not know how to serialize a BigInt"
        );
        unsafe {
            thaw_json_destroy(value);
            thaw_json_destroy(decoded);
        }
    }

    #[test]
    fn destroying_last_host_root_does_not_leave_cleanup_error() {
        std::thread::spawn(|| {
            CLEANUP_HOST_RELEASES.with(|count| count.set(0));
            HOST_OPERATIONS.with(|slot| {
                slot.set(Some(HostOperations {
                    retain: retain_typed_scope_host,
                    release: release_with_cleanup_host_error,
                    get: reentrant_typed_scope_get,
                    query: cleanup_test_host_query,
                    date_set: unused_typed_scope_date,
                    set: unused_typed_scope_set,
                    predicate: unused_typed_scope_predicate,
                    enumerate: unused_typed_scope_text,
                }))
            });
            let first = leak(Value::Host(Rc::new(HostLease {
                handle: 11,
                release: release_with_cleanup_host_error,
                error_frame: Default::default(),
            })));
            unsafe { thaw_json_destroy(first) };
            CLEANUP_HOST_RELEASES.with(|count| assert_eq!(count.get(), 1));
            assert!(thaw_json_take_host_error().is_null());

            let second = leak(Value::Host(Rc::new(HostLease {
                handle: 12,
                release: release_with_cleanup_host_error,
                error_frame: Default::default(),
            })));
            assert_eq!(
                unsafe { CStr::from_ptr(thaw_json_typeof(second)) }.to_bytes(),
                b"object"
            );
            unsafe { thaw_json_destroy(second) };
            CLEANUP_HOST_RELEASES.with(|count| assert_eq!(count.get(), 2));
            assert!(thaw_json_take_host_error().is_null());

            set_host_error("original operation error".into());
            let third = leak(Value::Host(Rc::new(HostLease {
                handle: 13,
                release: release_with_cleanup_host_error,
                error_frame: Default::default(),
            })));
            unsafe { thaw_json_destroy(third) };
            CLEANUP_HOST_RELEASES.with(|count| assert_eq!(count.get(), 3));
            let original = thaw_json_take_host_error();
            assert_eq!(read_c_string(original), "original operation error");
            unsafe { thaw_arena::destroy_string(original.cast_mut()) };
        })
        .join()
        .unwrap();
    }

    #[test]
    fn typed_decode_scope_rollback_preserves_original_host_error() {
        std::thread::spawn(|| {
            HOST_OPERATIONS.with(|slot| {
                slot.set(Some(HostOperations {
                    retain: retain_typed_scope_host,
                    release: release_with_cleanup_host_error,
                    get: reentrant_typed_scope_get,
                    query: unused_typed_scope_text,
                    date_set: unused_typed_scope_date,
                    set: unused_typed_scope_set,
                    predicate: unused_typed_scope_predicate,
                    enumerate: unused_typed_scope_text,
                }))
            });
            let host = Value::Host(Rc::new(HostLease {
                handle: 12,
                release: release_with_cleanup_host_error,
                error_frame: Default::default(),
            }));
            let array = leak(Value::shared_array(vec![(host).into()]));
            set_host_error("original conversion error".into());
            thaw_json_typed_decode_scope_begin();
            let child = thaw_json_index(array, 0.0, std::ptr::null());
            assert_eq!(unsafe { thaw_json_handle_id(child) }, 12);
            thaw_json_typed_decode_scope_end(1);
            let original = thaw_json_take_host_error();
            assert_eq!(read_c_string(original), "original conversion error");
            unsafe { thaw_arena::destroy_string(original.cast_mut()) };

            thaw_json_typed_decode_scope_begin();
            let child = thaw_json_index(array, 0.0, std::ptr::null());
            assert_eq!(unsafe { thaw_json_handle_id(child) }, 12);
            thaw_json_typed_decode_scope_end(1);
            assert!(thaw_json_take_host_error().is_null());
            let discarded =
                CString::new(r#"{"root":{"v":null},"nodes":[],"leases":[12]}"#).unwrap();
            thaw_json_discard_graph_wire(discarded.as_ptr());
            assert!(thaw_json_take_host_error().is_null());
            let value = parse(r#"{"ok":1}"#);
            let ok = thaw_json_get(value, c"ok".as_ptr());
            assert_eq!(thaw_json_as_number(ok), 1.0);
            unsafe {
                thaw_json_destroy(ok);
                thaw_json_destroy(value);
                thaw_json_destroy(array)
            };
            // The source's final Host lease may itself set an error; it is
            // independent of the completed conversion.
            let final_error = thaw_json_take_host_error();
            if !final_error.is_null() {
                unsafe { thaw_arena::destroy_string(final_error.cast_mut()) };
            }
        })
        .join()
        .unwrap();
    }

    #[test]
    fn a_handle_on_an_element_survives_the_release_of_a_cyclic_owner() {
        let root = leak(Value::shared_object(Fields::new()));
        let child = parse(r#"{"n":1}"#);
        unsafe {
            thaw_json_object_set_json(child, c"back".as_ptr(), root);
            thaw_json_object_set_json(root, c"child".as_ptr(), child);
            thaw_json_destroy(child);
        }
        let held = thaw_json_get(root, c"child".as_ptr());
        unsafe { thaw_json_destroy(root) };
        let n = thaw_json_get(held, c"n".as_ptr());
        assert_eq!(thaw_json_as_number(n), 1.0);
        unsafe {
            thaw_json_destroy(n);
            thaw_json_destroy(held);
        }
    }

    #[test]
    fn a_reset_ends_every_handle_on_a_cell() {
        std::thread::spawn(|| {
            let root = parse(r#"{"child":{}}"#);
            let Value::Object(fields) = (unsafe { &*root }) else {
                unreachable!()
            };
            let Some(Slot::Cell(cell)) = shared_object_ref(fields).get(b"child".as_slice()) else {
                unreachable!()
            };
            let cell = cell.clone();
            let first = thaw_json_get(root, c"child".as_ptr());
            wait_as_json_root(first);
            register_waiting_json_roots();
            assert_eq!(thaw_json_get(root, c"child".as_ptr()), first);
            wait_as_json_root(first);
            register_waiting_json_roots();
            assert_eq!(Rc::strong_count(&cell), 4);
            thaw_arena::thaw_arena_reset();
            // the test's and the container's
            assert_eq!(Rc::strong_count(&cell), 2);
        })
        .join()
        .unwrap();
    }

    #[test]
    fn a_lent_cell_outlives_its_container_and_ignores_destroy() {
        std::thread::spawn(|| {
            thaw_arena::thaw_arena_enable_tracing();
            thaw_arena::arm_reclaim();
            let root = parse(r#"{"child":{"n":1}}"#);
            let held = thaw_json_get(root, c"child".as_ptr());
            assert_eq!(thaw_json_get(root, c"child".as_ptr()), held);
            unsafe {
                thaw_json_destroy(held);
                thaw_json_destroy(held);
                thaw_json_destroy(root);
            }
            let n = thaw_json_get(held, c"n".as_ptr());
            assert_eq!(thaw_json_as_number(n), 1.0);
        })
        .join()
        .unwrap();
    }

    #[test]
    fn typed_decode_scope_tracks_dynamic_retains_merges_and_excludes_reentry() {
        std::thread::spawn(|| {
            HOST_RELEASES.with(|count| count.set(0));
            TYPED_SCOPE_RETAINS.with(|count| count.set(0));
            HOST_OPERATIONS.with(|slot| {
                slot.set(Some(HostOperations {
                    retain: retain_typed_scope_host,
                    release: count_host_release,
                    get: reentrant_typed_scope_get,
                    query: unused_typed_scope_text,
                    date_set: unused_typed_scope_date,
                    set: unused_typed_scope_set,
                    predicate: unused_typed_scope_predicate,
                    enumerate: unused_typed_scope_text,
                }))
            });

            let host = Value::Host(Rc::new(HostLease {
                handle: 7,
                release: count_host_release,
                error_frame: Default::default(),
            }));
            let array = leak(Value::shared_array(vec![
                (host.clone()).into(),
                (host).into(),
            ]));
            thaw_json_typed_decode_scope_begin();
            for index in 0..2 {
                let child = thaw_json_index(array, index as f64, std::ptr::null());
                assert_eq!(unsafe { thaw_json_handle_id(child) }, 7);
                unsafe { thaw_json_destroy(child) };
            }
            thaw_json_typed_decode_scope_end(1);
            TYPED_SCOPE_RETAINS.with(|count| assert_eq!(count.get(), 2));
            HOST_RELEASES.with(|count| assert_eq!(count.get(), 2));

            let nested = leak(Value::shared_array(vec![Value::shared_object(
                Fields::from([(b"ok".to_vec(), number_value(1.0))]),
            )
            .into()]));
            let Value::Array(items) = (unsafe { &*nested }) else {
                unreachable!()
            };
            // the child handle shares the element's cell
            let Slot::Cell(cell) = &shared_array_ref(items)[0] else {
                unreachable!()
            };
            let before = Rc::strong_count(cell);
            thaw_json_typed_decode_scope_begin();
            thaw_json_typed_decode_scope_begin();
            let _child = thaw_json_index(nested, 0.0, std::ptr::null());
            assert_eq!(Rc::strong_count(cell), before + 1);
            thaw_json_typed_decode_scope_end(2);
            thaw_json_typed_decode_scope_end(1);
            assert_eq!(Rc::strong_count(cell), before);

            let source = parse(r#"{"x":{"ok":1}}"#);
            REENTRANT_SOURCE.with(|slot| slot.set(source));
            let host_root = leak(Value::Host(Rc::new(HostLease {
                handle: 9,
                release: count_host_release,
                error_frame: Default::default(),
            })));
            thaw_json_typed_decode_scope_begin();
            let _outer = thaw_json_get(host_root, c"reenter".as_ptr());
            thaw_json_typed_decode_scope_end(1);
            let escaped = REENTRANT_CHILD.with(|slot| slot.replace(std::ptr::null_mut()));
            assert!(!escaped.is_null());
            let ok = thaw_json_get(escaped, c"ok".as_ptr());
            assert_eq!(thaw_json_as_number(ok), 1.0);
            unsafe {
                thaw_json_destroy(ok);
                thaw_json_destroy(escaped);
                thaw_json_destroy(source);
                thaw_json_destroy(host_root);
                thaw_json_destroy(array);
                thaw_json_destroy(nested);
            }
        })
        .join()
        .unwrap();
    }

    #[test]
    fn callback_origin_transfer_owns_one_handle_until_closure_reclaim() {
        std::thread::spawn(|| {
            HOST_RELEASES.with(|count| count.set(0));
            TYPED_SCOPE_RETAINS.with(|count| count.set(0));
            HOST_OPERATIONS.with(|slot| {
                slot.set(Some(HostOperations {
                    retain: retain_typed_scope_host,
                    release: count_host_release,
                    get: reentrant_typed_scope_get,
                    query: callback_origin_test_query,
                    date_set: unused_typed_scope_date,
                    set: unused_typed_scope_set,
                    predicate: unused_typed_scope_predicate,
                    enumerate: unused_typed_scope_text,
                }))
            });
            thaw_arena::thaw_arena_enable_tracing();
            let host = leak(Value::Host(Rc::new(HostLease {
                handle: 42,
                release: count_host_release,
                error_frame: Default::default(),
            })));
            thaw_json_typed_decode_scope_begin();
            assert_eq!(unsafe { thaw_json_callback_origin_acquire(host) }, 42);
            let closure = thaw_arena::thaw_arena_alloc(24, 8);
            assert!(!closure.is_null());
            assert_eq!(thaw_json_register_callback_origin(closure, 42), 1);
            assert_eq!(thaw_json_callback_origin_handle(closure), 42);
            thaw_json_typed_decode_scope_end(0);
            HOST_RELEASES.with(|count| assert_eq!(count.get(), 0));
            let root = thaw_arena::ArenaRoot::new(closure as usize);
            thaw_arena::thaw_arena_reset();
            HOST_RELEASES.with(|count| assert_eq!(count.get(), 0));
            drop(root);
            thaw_arena::thaw_arena_reset();
            HOST_RELEASES.with(|count| assert_eq!(count.get(), 1));
            assert_eq!(thaw_json_callback_origin_handle(closure), 0);
            thaw_json_typed_decode_scope_begin();
            assert_eq!(unsafe { thaw_json_callback_origin_acquire(host) }, 42);
            thaw_json_typed_decode_scope_end(1);
            HOST_RELEASES.with(|count| assert_eq!(count.get(), 2));
            let forged = parse(r#"{"__thaw_js_handle_id__":42}"#);
            assert_eq!(unsafe { thaw_json_callback_origin_acquire(forged) }, 0);
            let branded = thaw_json_brand_wrapper(parse(r#"{"__thaw_js_handle_id__":42}"#));
            thaw_json_typed_decode_scope_begin();
            assert_eq!(unsafe { thaw_json_callback_origin_acquire(branded) }, 42);
            thaw_json_typed_decode_scope_end(1);
            TYPED_SCOPE_RETAINS.with(|count| assert_eq!(count.get(), 3));
            HOST_RELEASES.with(|count| assert_eq!(count.get(), 3));
            unsafe {
                thaw_json_destroy(forged);
                thaw_json_destroy(branded);
                thaw_json_destroy(host)
            };
            HOST_RELEASES.with(|count| assert_eq!(count.get(), 4));
        })
        .join()
        .unwrap();
    }

    #[test]
    fn callback_origin_early_release_is_idempotent_and_clears_the_sidecar_once() {
        std::thread::spawn(|| {
            HOST_RELEASES.with(|count| count.set(0));
            HOST_OPERATIONS.with(|slot| {
                slot.set(Some(HostOperations {
                    retain: retain_typed_scope_host,
                    release: count_host_release,
                    get: reentrant_typed_scope_get,
                    query: callback_origin_test_query,
                    date_set: unused_typed_scope_date,
                    set: unused_typed_scope_set,
                    predicate: unused_typed_scope_predicate,
                    enumerate: unused_typed_scope_text,
                }))
            });
            thaw_arena::thaw_arena_enable_tracing();
            let host = leak(Value::Host(Rc::new(HostLease {
                handle: 42,
                release: count_host_release,
                error_frame: Default::default(),
            })));
            thaw_json_typed_decode_scope_begin();
            assert_eq!(unsafe { thaw_json_callback_origin_acquire(host) }, 42);
            let closure = thaw_arena::thaw_arena_alloc(24, 8);
            assert_eq!(thaw_json_register_callback_origin(closure, 42), 1);
            thaw_json_typed_decode_scope_end(0);
            assert_eq!(thaw_json_release_callback_origin(closure), 1);
            HOST_RELEASES.with(|count| assert_eq!(count.get(), 1));
            assert_eq!(thaw_json_callback_origin_handle(closure), 0);
            // a second release, a null closure and the later arena reset release nothing more
            assert_eq!(thaw_json_release_callback_origin(closure), 0);
            assert_eq!(thaw_json_release_callback_origin(std::ptr::null()), 0);
            thaw_arena::thaw_arena_reset();
            HOST_RELEASES.with(|count| assert_eq!(count.get(), 1));
            unsafe { thaw_json_destroy(host) };
        })
        .join()
        .unwrap();
    }

    #[test]
    fn callback_origin_nested_failure_rolls_back_and_rejects_non_functions() {
        std::thread::spawn(|| {
            HOST_RELEASES.with(|count| count.set(0));
            TYPED_SCOPE_RETAINS.with(|count| count.set(0));
            HOST_OPERATIONS.with(|slot| {
                slot.set(Some(HostOperations {
                    retain: retain_typed_scope_host,
                    release: count_host_release,
                    get: reentrant_typed_scope_get,
                    query: callback_origin_test_query,
                    date_set: unused_typed_scope_date,
                    set: unused_typed_scope_set,
                    predicate: unused_typed_scope_predicate,
                    enumerate: unused_typed_scope_text,
                }))
            });
            thaw_arena::thaw_arena_enable_tracing();
            let invalid = leak(Value::Host(Rc::new(HostLease {
                handle: 43,
                release: count_host_release,
                error_frame: Default::default(),
            })));
            thaw_json_typed_decode_scope_begin();
            assert_eq!(unsafe { thaw_json_callback_origin_acquire(invalid) }, 0);
            TYPED_SCOPE_RETAINS.with(|count| assert_eq!(count.get(), 0));
            let error = thaw_json_take_host_error();
            assert_eq!(to_str(error), "Callback origin is not a function");
            unsafe { thaw_arena::destroy_string(error.cast_mut()) };
            thaw_json_typed_decode_scope_end(1);
            let valid = leak(Value::Host(Rc::new(HostLease {
                handle: 42,
                release: count_host_release,
                error_frame: Default::default(),
            })));
            thaw_json_typed_decode_scope_begin();
            thaw_json_typed_decode_scope_begin();
            assert_eq!(unsafe { thaw_json_callback_origin_acquire(valid) }, 42);
            let closure = thaw_arena::thaw_arena_alloc(24, 8);
            assert_eq!(thaw_json_register_callback_origin(closure, 42), 1);
            thaw_json_typed_decode_scope_end(2);
            assert_eq!(thaw_json_callback_origin_handle(closure), 42);
            thaw_json_typed_decode_scope_end(1);
            assert_eq!(thaw_json_callback_origin_handle(closure), 0);
            TYPED_SCOPE_RETAINS.with(|count| assert_eq!(count.get(), 1));
            HOST_RELEASES.with(|count| assert_eq!(count.get(), 1));
            thaw_arena::thaw_arena_reset();
            HOST_RELEASES.with(|count| assert_eq!(count.get(), 1));
            unsafe {
                thaw_json_destroy(valid);
                thaw_json_destroy(invalid);
            }
        })
        .join()
        .unwrap();
    }

    #[test]
    fn arena_owned_host_receiver_survives_root_then_releases() {
        std::thread::spawn(|| {
            HOST_RELEASES.with(|count| count.set(0));
            thaw_arena::thaw_arena_enable_tracing();
            let receiver = leak(Value::Host(Rc::new(HostLease {
                handle: 29,
                release: count_host_release,
                error_frame: Default::default(),
            })));
            assert_eq!(thaw_json_track_arena_owned_root(receiver), receiver);
            let cell = thaw_arena::thaw_arena_alloc(
                std::mem::size_of::<usize>(),
                std::mem::align_of::<usize>(),
            );
            assert!(!cell.is_null());
            unsafe { (cell as *mut usize).write(receiver as usize) };
            let root = thaw_arena::ArenaRoot::new(cell as usize);
            thaw_arena::thaw_arena_reset();
            HOST_RELEASES.with(|count| assert_eq!(count.get(), 0));
            assert!(arena_owned_roots(|roots| roots
                .borrow()
                .contains_key(&(receiver as usize))));
            drop(root);
            thaw_arena::thaw_arena_reset();
            HOST_RELEASES.with(|count| assert_eq!(count.get(), 1));
            assert!(!arena_owned_roots(|roots| roots
                .borrow()
                .contains_key(&(receiver as usize))));
        })
        .join()
        .unwrap();
    }

    #[test]
    fn host_release_nested_reset_preserves_fresh_arena_metadata() {
        std::thread::spawn(|| {
            HOST_RELEASES.with(|count| count.set(0));
            NESTED_ARENA_RELEASE_ARMED.with(|armed| armed.set(true));
            thaw_arena::thaw_arena_enable_tracing();
            let old = leak(Value::Host(Rc::new(HostLease {
                handle: 50,
                release: release_host_with_nested_reset,
                error_frame: Default::default(),
            })));
            assert_eq!(thaw_json_track_arena_owned_root(old), old);

            thaw_arena::thaw_arena_reset();

            let fresh = NESTED_ARENA_FRESH.with(Cell::get);
            let token = NESTED_ARENA_FRESH_TOKEN.with(Cell::get);
            assert_ne!(fresh, 0);
            assert_ne!(token, 0);
            assert!(arena_owned_roots(|roots| roots
                .borrow()
                .contains_key(&fresh)));
            assert!(thaw_arena::contains_allocation(token));
            assert!(NESTED_ARENA_FRESH_FROZEN.with(Cell::get));
            assert!(NESTED_ARENA_FRESH_FROZEN_AFTER.with(Cell::get));
            assert!(unsafe { thaw_object_state(token as *const u8, 2) });
            let (adapter, original) = NESTED_ARENA_ALIAS.with(Cell::get);
            assert_ne!(adapter, 0);
            assert_ne!(original, 0);
            assert_eq!(NESTED_ARENA_ALIAS_AFTER.with(Cell::get), original);
            assert_eq!(
                thaw_closure_alias_resolve(adapter as *const u8) as usize,
                original
            );
            HOST_RELEASES.with(|count| assert_eq!(count.get(), 1));

            thaw_arena::thaw_arena_reset();

            assert!(!arena_owned_roots(|roots| roots
                .borrow()
                .contains_key(&fresh)));
            assert!(!thaw_arena::contains_allocation(token));
            assert!(!unsafe { thaw_object_state(token as *const u8, 2) });
            assert_eq!(
                thaw_closure_alias_resolve(adapter as *const u8) as usize,
                adapter
            );
            HOST_RELEASES.with(|count| assert_eq!(count.get(), 1));
        })
        .join()
        .unwrap();
    }

    extern "C" fn failing_json_host_set(
        _: u64,
        _: *const c_char,
        _: *const c_char,
    ) -> HostHandleResult {
        HostHandleResult {
            value: 0,
            error: thaw_arena::owned_string(b"proxy setter exploded").cast_const(),
        }
    }

    extern "C" fn collection_snapshot_query(handle: u64, operation: u8) -> HostTextResult {
        let value = match (handle, operation) {
            (901, 24) => b"map".as_slice(),
            (902, 24) => b"set".as_slice(),
            (904, 24) => b"map".as_slice(),
            _ => b"".as_slice(),
        };
        HostTextResult {
            value: thaw_arena::owned_string(value),
            error: std::ptr::null(),
        }
    }

    extern "C" fn collection_snapshot_enumerate(handle: u64, operation: u8) -> HostTextResult {
        let graph = match (handle, operation) {
            (901, 10) => Some(br#"{"root":{"r":0},"nodes":[{"a":[{"v":"key"},{"v":3}],"p":[["0",{"v":"key"},7],["1",{"v":3},7],["length",{"v":2},1]]}],"leases":[],"napiLeases":[]}"#.as_slice()),
            (902, 11) => Some(br#"{"root":{"r":0},"nodes":[{"a":[{"v":4},{"v":5}],"p":[["0",{"v":4},7],["1",{"v":5},7],["length",{"v":2},1]]}],"leases":[],"napiLeases":[]}"#.as_slice()),
            _ => None,
        };
        if let Some(graph) = graph {
            HostTextResult {
                value: thaw_arena::owned_string(graph),
                error: std::ptr::null(),
            }
        } else {
            HostTextResult {
                value: std::ptr::null(),
                error: thaw_arena::owned_string(b"original intrinsic error"),
            }
        }
    }

    fn install_collection_snapshot_operations() {
        HOST_OPERATIONS.with(|slot| {
            slot.set(Some(HostOperations {
                retain: host_array_test_retain,
                release: host_array_test_release,
                get: host_array_test_get,
                query: collection_snapshot_query,
                date_set: unused_typed_scope_date,
                set: unused_typed_scope_set,
                predicate: unused_typed_scope_predicate,
                enumerate: collection_snapshot_enumerate,
            }))
        });
    }

    #[test]
    fn host_collection_snapshot_copies_root_and_preserves_intrinsic_errors() {
        std::thread::spawn(|| {
            install_collection_snapshot_operations();
            let map = host_array_test_value(901);
            let snapshot = unsafe { thaw_json_host_collection_snapshot(map, 1) };
            assert!(!snapshot.is_null());
            assert_eq!(unsafe { &*snapshot }.as_array().map(Vec::len), Some(2));
            assert_eq!(
                unsafe { &*snapshot }.as_array().unwrap()[0].as_str(),
                Some("key")
            );
            assert!(thaw_json_take_host_error().is_null());
            unsafe { thaw_json_destroy(snapshot) };

            let set = host_array_test_value(902);
            let set_snapshot = unsafe { thaw_json_host_collection_snapshot(set, 2) };
            assert_eq!(unsafe { &*set_snapshot }.as_array().map(Vec::len), Some(2));
            assert!(thaw_json_take_host_error().is_null());
            unsafe { thaw_json_destroy(set_snapshot) };

            let failed_map = host_array_test_value(904);
            let failed = unsafe { thaw_json_host_collection_snapshot(failed_map, 1) };
            assert!(failed.is_null());
            let error = thaw_json_take_host_error();
            assert_eq!(read_c_string(error), "original intrinsic error");
            unsafe { thaw_arena::destroy_string(error.cast_mut()) };
            unsafe {
                thaw_json_destroy(map);
                thaw_json_destroy(set);
                thaw_json_destroy(failed_map);
            }
            HOST_OPERATIONS.with(|slot| slot.set(None));
        })
        .join()
        .unwrap();
    }

    #[test]
    fn host_collection_snapshot_rejects_plain_json_and_missing_host_operations() {
        std::thread::spawn(|| {
            let plain = parse(r#"{"__thaw_map_entries__":[]}"#);
            assert!(unsafe { thaw_json_host_collection_snapshot(plain, 1) }.is_null());
            let error = thaw_json_take_host_error();
            assert!(read_c_string(error).starts_with("\u{1}TypeError\u{1}"));
            unsafe { thaw_arena::destroy_string(error.cast_mut()) };
            unsafe { thaw_json_destroy(plain) };

            HOST_OPERATIONS.with(|slot| slot.set(None));
            HOST_RELEASES.with(|count| count.set(0));
            let host = leak(Value::Host(Rc::new(HostLease {
                handle: 903,
                release: count_host_release,
                error_frame: Default::default(),
            })));
            assert!(unsafe { thaw_json_host_collection_snapshot(host, 1) }.is_null());
            let error = thaw_json_take_host_error();
            assert_eq!(read_c_string(error), "Host operations unavailable");
            unsafe { thaw_arena::destroy_string(error.cast_mut()) };
            unsafe { thaw_json_destroy(host) };
            HOST_RELEASES.with(|count| assert_eq!(count.get(), 1));
        })
        .join()
        .unwrap();
    }

    #[test]
    fn owned_json_host_setter_error_preserves_error_and_retires_source_once() {
        std::thread::spawn(|| {
            HOST_RELEASES.with(|count| count.set(0));
            HOST_OPERATIONS.with(|slot| {
                slot.set(Some(HostOperations {
                    retain: retain_typed_scope_host,
                    release: count_host_release,
                    get: reentrant_typed_scope_get,
                    query: unused_typed_scope_text,
                    date_set: unused_typed_scope_date,
                    set: failing_json_host_set,
                    predicate: unused_typed_scope_predicate,
                    enumerate: unused_typed_scope_text,
                }))
            });
            let receiver = leak(Value::Host(Rc::new(HostLease {
                handle: 901,
                release: count_host_release,
                error_frame: Default::default(),
            })));
            let source = leak(Value::Host(Rc::new(HostLease {
                handle: 902,
                release: count_host_release,
                error_frame: Default::default(),
            })));

            unsafe { thaw_json_object_set_json_owned(receiver, c"value".as_ptr(), source) };
            let error = thaw_json_take_host_error();
            assert!(
                !error.is_null(),
                "the host setter failure must survive ownership consumption"
            );
            assert_eq!(to_str(error), "proxy setter exploded");
            unsafe { thaw_arena::destroy_string(error.cast_mut()) };
            HOST_RELEASES.with(|count| {
                assert_eq!(
                    count.get(),
                    1,
                    "the consumed source wrapper is retired once even when host assignment fails"
                )
            });

            unsafe { thaw_json_destroy(receiver) };
            HOST_RELEASES.with(|count| {
                assert_eq!(
                    count.get(),
                    2,
                    "the destination wrapper remains live until its own destruction"
                )
            });
            HOST_OPERATIONS.with(|slot| slot.set(None));
        })
        .join()
        .unwrap();
    }

    #[test]
    fn moving_tracked_receiver_into_object_does_not_release_twice() {
        std::thread::spawn(|| {
            HOST_RELEASES.with(|count| count.set(0));
            thaw_arena::thaw_arena_enable_tracing();
            let receiver = leak(Value::Host(Rc::new(HostLease {
                handle: 30,
                release: count_host_release,
                error_frame: Default::default(),
            })));
            assert_eq!(thaw_json_track_arena_owned_root(receiver), receiver);
            let object = thaw_json_object_new();
            unsafe { thaw_json_object_set_json_owned(object, c"receiver".as_ptr(), receiver) };
            assert!(!arena_owned_roots(|roots| roots
                .borrow()
                .contains_key(&(receiver as usize))));
            HOST_RELEASES.with(|count| assert_eq!(count.get(), 0));
            unsafe { thaw_json_destroy(object) };
            HOST_RELEASES.with(|count| assert_eq!(count.get(), 1));
            thaw_arena::thaw_arena_reset();
            HOST_RELEASES.with(|count| assert_eq!(count.get(), 1));
        })
        .join()
        .unwrap();
    }

    #[test]
    fn nonarena_owner_edge_keeps_escaped_receiver_until_owner_released() {
        std::thread::spawn(|| {
            HOST_RELEASES.with(|count| count.set(0));
            thaw_arena::thaw_arena_enable_tracing();
            let receiver = leak(Value::Host(Rc::new(HostLease {
                handle: 31,
                release: count_host_release,
                error_frame: Default::default(),
            })));
            assert_eq!(thaw_json_track_arena_owned_root(receiver), receiver);
            // A settled Promise is also a non-arena Box with a registered
            // owner→result edge; its caller keeps the Promise handle rooted.
            let owner = Box::into_raw(Box::new(0_usize));
            thaw_arena::replace_reference(owner as usize, 0, receiver as usize);
            let root = thaw_arena::ArenaRoot::new(owner as usize);
            thaw_arena::thaw_arena_reset();
            HOST_RELEASES.with(|count| assert_eq!(count.get(), 0));
            drop(root);
            thaw_arena::forget_references(owner as usize);
            unsafe { drop(Box::from_raw(owner)) };
            thaw_arena::thaw_arena_reset();
            HOST_RELEASES.with(|count| assert_eq!(count.get(), 1));
        })
        .join()
        .unwrap();
    }

    #[test]
    fn live_host_helper_enrolls_its_fresh_owned_box() {
        std::thread::spawn(|| {
            HOST_RELEASES.with(|count| count.set(0));
            TYPED_SCOPE_RETAINS.with(|count| count.set(0));
            HOST_OPERATIONS.with(|slot| {
                slot.set(Some(HostOperations {
                    retain: retain_typed_scope_host,
                    release: count_host_release,
                    get: reentrant_typed_scope_get,
                    query: owned_receiver_test_host_query,
                    date_set: unused_typed_scope_date,
                    set: unused_typed_scope_set,
                    predicate: unused_typed_scope_predicate,
                    enumerate: unused_typed_scope_text,
                }))
            });
            thaw_arena::thaw_arena_enable_tracing();
            let value = thaw_json_host_from_borrowed_handle(32);
            assert!(!value.is_null());
            assert!(arena_owned_roots(|roots| roots
                .borrow()
                .contains_key(&(value as usize))));
            TYPED_SCOPE_RETAINS.with(|count| assert_eq!(count.get(), 1));
            thaw_arena::thaw_arena_reset();
            HOST_RELEASES.with(|count| assert_eq!(count.get(), 1));
            assert!(!arena_owned_roots(|roots| roots
                .borrow()
                .contains_key(&(value as usize))));
        })
        .join()
        .unwrap();
    }

    #[test]
    fn fresh_array_and_take_roots_are_reclaimed_by_arena_reset() {
        std::thread::spawn(|| {
            thaw_arena::thaw_arena_enable_tracing();
            for _ in 0..100 {
                let array = thaw_json_array_new();
                assert!(!array.is_null());
            }
            assert_eq!(
                arena_owned_roots(|roots| roots.borrow().len()),
                100,
                "every fresh array is an arena-owned root"
            );
            thaw_arena::thaw_arena_reset();
            assert_eq!(
                arena_owned_roots(|roots| roots.borrow().len()),
                0,
                "unreachable fresh roots are reclaimed at reset"
            );
        })
        .join()
        .unwrap();
    }

    #[test]
    fn arena_reset_release_reentry_does_not_destroy_second_root_twice() {
        std::thread::spawn(|| {
            HOST_RELEASES.with(|count| count.set(0));
            TRACKED_RELEASE_REENTERED.with(|active| active.set(false));
            thaw_arena::thaw_arena_enable_tracing();
            let first = leak(Value::Host(Rc::new(HostLease {
                handle: 41,
                release: release_and_destroy_other_tracked_root,
                error_frame: Default::default(),
            })));
            let second = leak(Value::Host(Rc::new(HostLease {
                handle: 42,
                release: release_and_destroy_other_tracked_root,
                error_frame: Default::default(),
            })));
            TRACKED_REENTRANT_ROOTS.with(|roots| roots.set((first as usize, second as usize)));
            assert_eq!(thaw_json_track_arena_owned_root(first), first);
            assert_eq!(thaw_json_track_arena_owned_root(second), second);
            thaw_arena::thaw_arena_reset();
            HOST_RELEASES.with(|count| assert_eq!(count.get(), 2));
            assert!(arena_owned_roots(|roots| roots.borrow().is_empty()));
        })
        .join()
        .unwrap();
    }

    #[test]
    fn dependency_compile_writable_expression() {
        unsafe extern "C" {
            fn thaw_object_set_state(object: *const u8, operation: u8) -> bool;
        }

        let assert_number = |object: *mut Value, key: *const c_char, expected: f64| {
            let value = thaw_json_get(object, key);
            assert_eq!(thaw_json_as_number(value), expected);
            unsafe { thaw_json_destroy(value) };
        };

        let extensible = parse(r#"{"own":1}"#);
        let extensible_alias = leak(unsafe { (&*extensible).clone() });
        assert_eq!(
            unsafe { thaw_json_strict_equal(extensible, extensible_alias) },
            1
        );
        thaw_json_object_set_number(extensible, c"own".as_ptr(), 2.0);
        thaw_json_object_set_number(extensible_alias, c"new".as_ptr(), 3.0);
        assert_number(extensible, c"own".as_ptr(), 2.0);
        assert_number(extensible_alias, c"new".as_ptr(), 3.0);
        let extensible_source = parse(r#"{"own":4,"assigned":5}"#);
        unsafe { thaw_json_object_assign(extensible_alias, extensible_source) };
        assert_eq!(thaw_json_take_assign_error(), 0);
        assert_number(extensible, c"own".as_ptr(), 4.0);
        assert_number(extensible, c"assigned".as_ptr(), 5.0);

        let prevented = parse(r#"{"own":1}"#);
        let prevented_alias = leak(unsafe { (&*prevented).clone() });
        assert_eq!(
            unsafe { thaw_json_strict_equal(prevented, prevented_alias) },
            1
        );
        assert!(unsafe { thaw_object_set_state(thaw_json_state_key(prevented), 1) });
        thaw_json_object_set_number(prevented, c"own".as_ptr(), 2.0);
        thaw_json_object_set_number(prevented_alias, c"new".as_ptr(), 3.0);
        assert_number(prevented_alias, c"own".as_ptr(), 2.0);
        assert_eq!(unsafe { thaw_json_has_own(prevented, c"new".as_ptr()) }, 0);
        let prevented_source = parse(r#"{"own":4,"new":5}"#);
        unsafe { thaw_json_object_assign(prevented_alias, prevented_source) };
        assert_eq!(thaw_json_take_assign_error(), 1);
        assert_number(prevented, c"own".as_ptr(), 4.0);
        assert_eq!(
            unsafe { thaw_json_has_own(prevented_alias, c"new".as_ptr()) },
            0
        );

        let sealed = parse(r#"{"own":1}"#);
        let sealed_alias = leak(unsafe { (&*sealed).clone() });
        assert_eq!(unsafe { thaw_json_strict_equal(sealed, sealed_alias) }, 1);
        assert!(unsafe { thaw_object_set_state(thaw_json_state_key(sealed), 2) });
        thaw_json_object_set_number(sealed, c"own".as_ptr(), 2.0);
        thaw_json_object_set_number(sealed_alias, c"new".as_ptr(), 3.0);
        assert_number(sealed_alias, c"own".as_ptr(), 2.0);
        assert_eq!(unsafe { thaw_json_has_own(sealed, c"new".as_ptr()) }, 0);
        let sealed_source = parse(r#"{"own":4,"new":5}"#);
        unsafe { thaw_json_object_assign(sealed, sealed_source) };
        assert_eq!(thaw_json_take_assign_error(), 1);
        assert_number(sealed_alias, c"own".as_ptr(), 4.0);
        assert_eq!(
            unsafe { thaw_json_has_own(sealed_alias, c"new".as_ptr()) },
            0
        );

        let frozen = parse(r#"{"own":1}"#);
        let frozen_alias = leak(unsafe { (&*frozen).clone() });
        assert_eq!(unsafe { thaw_json_strict_equal(frozen, frozen_alias) }, 1);
        assert!(unsafe { thaw_object_set_state(thaw_json_state_key(frozen), 3) });
        thaw_json_object_set_number(frozen, c"own".as_ptr(), 2.0);
        thaw_json_object_set_number(frozen_alias, c"new".as_ptr(), 3.0);
        assert_number(frozen, c"own".as_ptr(), 1.0);
        assert_eq!(
            unsafe { thaw_json_has_own(frozen_alias, c"new".as_ptr()) },
            0
        );
        let frozen_source = parse(r#"{"own":4,"new":5}"#);
        unsafe { thaw_json_object_assign(frozen_alias, frozen_source) };
        assert_eq!(thaw_json_take_assign_error(), 1);
        assert_number(frozen, c"own".as_ptr(), 1.0);
        assert_eq!(unsafe { thaw_json_has_own(frozen, c"new".as_ptr()) }, 0);

        unsafe {
            thaw_json_destroy(extensible_source);
            thaw_json_destroy(extensible_alias);
            thaw_json_destroy(extensible);
            thaw_json_destroy(prevented_source);
            thaw_json_destroy(prevented_alias);
            thaw_json_destroy(prevented);
            thaw_json_destroy(sealed_source);
            thaw_json_destroy(sealed_alias);
            thaw_json_destroy(sealed);
            thaw_json_destroy(frozen_source);
            thaw_json_destroy(frozen_alias);
            thaw_json_destroy(frozen);
        }
    }

    #[test]
    fn dependency_compile_as_string_variants() {
        let assert_string_after_destroy = |value: *mut Value, expected: &[u8]| {
            let output = thaw_json_as_string(value);
            assert!(!output.is_null());
            unsafe { thaw_json_destroy(value) };
            assert_eq!(
                unsafe { thaw_arena::NativeStr::from_ptr(output) }.to_bytes(),
                expected
            );
            unsafe { thaw_cstring_destroy(output.cast_mut()) };
        };

        assert_string_after_destroy(leak(Value::Bool(true)), b"true");
        assert_string_after_destroy(leak(Value::Bool(false)), b"false");

        for (number, source, expected) in [
            (serde_json::Number::from(-7_i64), None, "-7"),
            (serde_json::Number::from(42_u64), None, "42"),
            (
                serde_json::Number::from(9_007_199_254_740_993_u64),
                Some("9007199254740993"),
                "9007199254740992",
            ),
            (
                serde_json::Number::from(i64::MAX),
                Some("9223372036854775807"),
                "9223372036854776000",
            ),
            (
                serde_json::Number::from(u64::MAX),
                Some("18446744073709551615"),
                "18446744073709552000",
            ),
        ] {
            let constructed = leak(Value::Number(number));
            if let Some(source) = source {
                let parsed = parse(source);
                assert_eq!(
                    thaw_json_as_number(constructed).to_bits(),
                    thaw_json_as_number(parsed).to_bits(),
                );
                assert_string_after_destroy(parsed, expected.as_bytes());
            }
            assert_string_after_destroy(constructed, expected.as_bytes());
        }

        for (number, expected) in [
            (1.0, "1"),
            (-0.0, "0"),
            (1.5, "1.5"),
            (1e20, "100000000000000000000"),
            (1e21, "1e+21"),
            (1e-6, "0.000001"),
            (1e-7, "1e-7"),
        ] {
            let value = leak(number_value(number));
            assert_eq!(thaw_json_as_number(value).to_bits(), number.to_bits());
            assert_string_after_destroy(value, expected.as_bytes());
        }

        for (number, expected) in [
            (f64::NAN, "NaN"),
            (f64::INFINITY, "Infinity"),
            (f64::NEG_INFINITY, "-Infinity"),
        ] {
            assert_string_after_destroy(leak(number_value(number)), expected.as_bytes());
        }

        assert_string_after_destroy(parse(r#""text""#), b"text");
        assert_string_after_destroy(
            leak(Value::BigInt("-18446744073709551617".to_string())),
            b"-18446744073709551617",
        );
        assert_string_after_destroy(thaw_json_null(), b"null");
        assert_string_after_destroy(parse(r#"{"$__thaw_napi_undefined$":true}"#), b"undefined");
        assert_string_after_destroy(parse(r#"[1,null,"x"]"#), b"1,,x");
        assert_string_after_destroy(parse("{}"), b"[object Object]");

        let wtf8 = wtf8_encode_utf16(&[0xD800, 0]);
        assert_string_after_destroy(leak(Value::Wtf8(wtf8.clone())), &wtf8);
    }

    #[test]
    fn stringify_cycle_error_names_the_circle_like_v8() {
        fn cyclic(depth: usize) -> Value {
            // root -> a0 -> a1 ... -> root, each hop under a distinct key
            let root = Value::shared_object(Fields::new());
            let mut tail = root.clone();
            for hop in 0..depth {
                let next = Value::shared_object(Fields::new());
                if let Value::Object(fields) = &tail {
                    unsafe {
                        (*fields.get())
                            .insert(format!("k{hop}").into_bytes(), (next.clone()).into())
                    };
                }
                tail = next;
            }
            if let Value::Object(fields) = &tail {
                unsafe { (*fields.get()).insert(b"back".to_vec(), (root.clone()).into()) };
            }
            root
        }
        let message = |value: &Value| {
            begin_stringify();
            let mut out = Vec::new();
            write_json_value(value, &mut out, None, 0);
            assert_eq!(thaw_json_take_stringify_error(), 1);
            let text = STRINGIFY_CYCLE_MESSAGE
                .with(|slot| slot.borrow_mut().take())
                .unwrap();
            // Leak the cycle: `Rc` cannot free it, and the test is short-lived.
            std::mem::forget(value.clone());
            text
        };
        assert_eq!(
            message(&cyclic(0)),
            "Converting circular structure to JSON\n    --> starting at object with constructor 'Object'\n    --- property 'back' closes the circle"
        );
        assert_eq!(
            message(&cyclic(2)),
            "Converting circular structure to JSON\n    --> starting at object with constructor 'Object'\n    |     property 'k0' -> object with constructor 'Object'\n    |     property 'k1' -> object with constructor 'Object'\n    --- property 'back' closes the circle"
        );
        assert_eq!(
            message(&cyclic(5)),
            "Converting circular structure to JSON\n    --> starting at object with constructor 'Object'\n    |     property 'k0' -> object with constructor 'Object'\n    |     property 'k1' -> object with constructor 'Object'\n    |     ...\n    |     property 'k4' -> object with constructor 'Object'\n    --- property 'back' closes the circle"
        );
    }
}

#[cfg(test)]
mod handle_zero_undefined_tests {
    use super::*;

    /// Handle 0 is `undefined` at every thaw-js boundary: it materializes the undefined sentinel and
    /// never retains (so host operations are not needed for it either).
    #[test]
    fn handle_zero_materializes_undefined_without_retaining() {
        std::thread::spawn(|| {
            HOST_ERROR.with(|error| error.borrow_mut().take());
            HOST_OPERATIONS.with(|slot| slot.set(None));

            let borrowed = thaw_json_from_borrowed_handle(0);
            assert!(!borrowed.is_null());
            assert!(is_napi_undefined(unsafe { &*borrowed }));
            assert!(HOST_ERROR.with(|error| error.borrow().is_none()));

            assert!(host_value_from_owned_handle(0).is_some_and(|v| is_napi_undefined(&v)));
            assert!(host_value_from_borrowed_handle(0).is_some_and(|v| is_napi_undefined(&v)));
        })
        .join()
        .unwrap();
    }

    /// The one-key marker `{"__thaw_tjs_handle__": 0}` adopts to `undefined`, not to a plain marker.
    #[test]
    fn handle_zero_marker_adopts_to_undefined() {
        std::thread::spawn(|| {
            HOST_OPERATIONS.with(|slot| slot.set(None));
            let marker = leak(Value::shared_object(Fields::from([(
                b"__thaw_tjs_handle__".to_vec(),
                number_value(0.0),
            )])));
            let adopted = thaw_json_adopt_handle_marker(marker);
            assert!(!adopted.is_null());
            assert!(is_napi_undefined(unsafe { &*adopted }));
        })
        .join()
        .unwrap();
    }
}

/// `thaw_json_destroy` frees a uniquely owned tree in one pass and falls back to the graph analysis for whatever is
/// still shared. The pre-fusion path (`release_isolated_json_cycles` then a recursive Box drop) is kept here as the
/// reference the fused path must agree with.
#[cfg(test)]
mod fused_destroy_tests {
    use super::*;

    thread_local! {
        static HOSTS: Cell<usize> = const { Cell::new(0) };
        static LEASES: Cell<usize> = const { Cell::new(0) };
    }

    extern "C" fn count_host(_handle: u64) -> u8 {
        HOSTS.with(|c| c.set(c.get() + 1));
        1
    }

    extern "C" fn count_lease(_reference: u64) -> u8 {
        LEASES.with(|c| c.set(c.get() + 1));
        1
    }

    fn reset_counts() {
        HOSTS.with(|c| c.set(0));
        LEASES.with(|c| c.set(0));
    }

    fn counts() -> (usize, usize) {
        (HOSTS.with(Cell::get), LEASES.with(Cell::get))
    }

    fn host(handle: u64) -> Value {
        Value::Host(Rc::new(HostLease {
            handle,
            release: count_host,
            error_frame: Default::default(),
        }))
    }

    fn lease() -> Rc<NapiLease> {
        Rc::new(NapiLease {
            handle: 1,
            reference: 1,
            release: count_lease,
        })
    }

    fn object() -> Value {
        Value::shared_object(Fields::new())
    }

    fn array() -> Value {
        Value::shared_array(Vec::new())
    }

    fn set(parent: &Value, key: &str, child: Value) {
        match parent {
            Value::Object(fields) => {
                shared_object_ref_mut(fields).insert(key.as_bytes().to_vec(), (child).into());
            }
            Value::Array(items) => shared_array_ref_mut(items).push((child).into()),
            _ => unreachable!(),
        }
    }

    fn weak_of(value: &Value) -> Box<dyn Fn() -> bool> {
        match value {
            Value::Object(fields) => {
                let weak = Rc::downgrade(fields);
                Box::new(move || weak.upgrade().is_some())
            }
            Value::Array(items) => {
                let weak = Rc::downgrade(items);
                Box::new(move || weak.upgrade().is_some())
            }
            _ => unreachable!(),
        }
    }

    fn destroy_old(value: *mut Value) {
        release_isolated_json_cycles(unsafe { &*value });
        drop(unsafe { Rc::from_raw(value) });
    }

    #[test]
    fn a_plain_tree_is_freed_without_the_analysis() {
        reset_counts();
        let root = object();
        let list = array();
        set(&list, "", host(1));
        set(&list, "", object());
        set(&root, "list", list);
        set(&root, "name", Value::String("x".into()));
        set(&root, "host", host(2));
        let alive = weak_of(&root);
        unsafe { thaw_json_destroy(leak(root)) };
        assert!(!alive());
        assert_eq!(counts(), (2, 0));
    }

    #[test]
    fn a_cycle_created_after_construction_is_severed() {
        let root = object();
        let child = object();
        set(&root, "child", child.clone());
        let (a, b) = (weak_of(&root), weak_of(&child));
        set(&child, "back", root.clone());
        drop(child);
        unsafe { thaw_json_destroy(leak(root)) };
        assert!(!a() && !b());
    }

    /// A child remembered as acyclic is analysed again once a mutation makes it part of a cycle.
    #[test]
    fn a_cycle_made_after_an_acyclic_proof_is_severed() {
        let root = object();
        let child = object();
        set(&child, "grandchild", object());
        set(&root, "child", child.clone());
        let (a, b) = (weak_of(&root), weak_of(&child));
        unsafe { thaw_json_destroy(leak(root.clone())) };
        set(&child, "back", root.clone());
        drop(child);
        unsafe { thaw_json_destroy(leak(root)) };
        assert!(!a() && !b());
    }

    #[test]
    fn a_cycle_below_a_unique_root_is_severed_by_the_fallback() {
        reset_counts();
        let root = object();
        let a = object();
        let b = array();
        set(&b, "", host(7));
        set(&a, "b", b.clone());
        set(&b, "", a.clone());
        set(&a, "self", a.clone());
        set(&root, "a", a.clone());
        let (wa, wb) = (weak_of(&a), weak_of(&b));
        drop((a, b));
        unsafe { thaw_json_destroy(leak(root)) };
        assert!(!wa() && !wb());
        assert_eq!(counts(), (1, 0));
    }

    #[test]
    fn a_child_shared_with_an_outside_owner_survives_with_its_subtree() {
        reset_counts();
        let root = object();
        let shared = object();
        let deep = array();
        set(&deep, "", host(3));
        set(&shared, "deep", deep.clone());
        set(&root, "shared", shared.clone());
        let (r, s, d) = (weak_of(&root), weak_of(&shared), weak_of(&deep));
        drop(deep);
        let outside = leak(shared);
        unsafe { thaw_json_destroy(leak(root)) };
        assert!(!r() && s() && d());
        assert_eq!(
            counts(),
            (0, 0),
            "the host stays leased while its owner lives"
        );
        unsafe { thaw_json_destroy(outside) };
        assert!(!s() && !d());
        assert_eq!(counts(), (1, 0));
    }

    #[test]
    fn a_child_shared_by_two_parents_in_one_tree_is_freed_once() {
        reset_counts();
        let root = array();
        let shared = object();
        set(&shared, "h", host(4));
        set(&root, "", shared.clone());
        set(&root, "", shared.clone());
        let a = weak_of(&shared);
        drop(shared);
        unsafe { thaw_json_destroy(leak(root)) };
        assert!(!a());
        assert_eq!(counts(), (1, 0));
    }

    #[test]
    fn parsed_values_assigned_into_another_tree_follow_their_owners() {
        let target = parse_for_test(r#"{"keep":{"a":[1,2]}}"#);
        let source = parse_for_test(r#"{"moved":{"b":[3]}}"#);
        let moved = thaw_json_get(source, c"moved".as_ptr());
        let alive_target = weak_of(unsafe { &*target });
        let alive_moved = weak_of(unsafe { &*moved });
        thaw_json_object_set_json(target, c"in".as_ptr(), moved);
        unsafe { thaw_json_destroy(moved) };
        unsafe { thaw_json_destroy(source) };
        assert!(alive_moved(), "still owned by the target");
        unsafe { thaw_json_destroy(target) };
        assert!(!alive_target() && !alive_moved());
    }

    fn parse_for_test(text: &str) -> *mut Value {
        let c = CString::new(text).unwrap();
        thaw_json_parse(c.as_ptr())
    }

    #[test]
    fn napi_leases_are_released_once_after_the_graph_is_gone() {
        reset_counts();
        let root = Value::shared_object_with_lease(Fields::new(), Some(lease()));
        let child = Value::shared_object_with_lease(Fields::new(), Some(lease()));
        set(&child, "up", root.clone());
        set(&root, "down", child);
        let alive = weak_of(&root);
        unsafe { thaw_json_destroy(leak(root)) };
        assert!(!alive());
        assert_eq!(counts(), (0, 2));
    }

    #[test]
    fn napi_lease_of_a_surviving_shared_node_is_kept() {
        reset_counts();
        let root = object();
        let kept = Value::shared_object_with_lease(Fields::new(), Some(lease()));
        set(&root, "kept", kept.clone());
        let outside = leak(kept);
        unsafe { thaw_json_destroy(leak(root)) };
        assert_eq!(counts(), (0, 0));
        unsafe { thaw_json_destroy(outside) };
        assert_eq!(counts(), (0, 1));
    }

    #[test]
    fn a_non_empty_prototype_table_takes_the_analysis_path() {
        reset_counts();
        let parent = object();
        let child = object();
        set(&child, "parent", parent.clone());
        set(&child, "h", host(5));
        let (p, c) = (weak_of(&parent), weak_of(&child));
        let parent = leak(parent);
        let child = leak(child);
        unsafe { thaw_json_set_prototype(parent, child) };
        assert_eq!(thaw_json_take_prototype_error(), 0);
        let plain = object();
        let plain_alive = weak_of(&plain);
        unsafe { thaw_json_destroy(leak(plain)) };
        assert!(!plain_alive());
        unsafe { thaw_json_destroy(parent) };
        assert!(p() && c());
        unsafe { thaw_json_destroy(child) };
        assert!(!p() && !c());
        assert_eq!(counts(), (1, 0));
    }

    #[test]
    fn structured_clone_and_graph_transport_copies_destroy_independently() {
        let original = parse_for_test(r#"{"a":[1,{"b":2}],"c":"d"}"#);
        let alive = weak_of(unsafe { &*original });
        thaw_json_object_set_json(original, c"self".as_ptr(), original);
        let clone = unsafe { thaw_json_structured_clone(original) };
        let clone_alive = weak_of(unsafe { &*clone });
        let encoded = thaw_json_graph_encode(original);
        let decoded = thaw_json_graph_decode(encoded);
        assert_eq!(thaw_json_take_graph_error(), 0);
        let decoded_alive = weak_of(unsafe { &*decoded });
        unsafe { thaw_json_destroy(original) };
        assert!(!alive());
        assert!(clone_alive() && decoded_alive());
        unsafe { thaw_json_destroy(clone) };
        assert!(!clone_alive() && decoded_alive());
        unsafe { thaw_json_destroy(decoded) };
        assert!(!decoded_alive());
    }

    #[test]
    fn a_very_deep_chain_is_freed_without_overflowing_the_stack() {
        let root = array();
        let alive_root = weak_of(&root);
        let mut tip = root.clone();
        for _ in 0..300_000 {
            let next = array();
            set(&tip, "", next.clone());
            tip = next;
        }
        set(&tip, "", host(6));
        reset_counts();
        drop(tip);
        let boxed = leak(root);
        unsafe { thaw_json_destroy(boxed) };
        assert!(!alive_root());
        assert_eq!(counts(), (1, 0));
    }

    /// Random graphs (sharing, cycles, hosts, leases, extra external owners) destroyed by the reference and by the
    /// fused path must free and keep exactly the same nodes and release exactly the same host and lease counts, and
    /// once every external owner is destroyed nothing may remain.
    #[test]
    fn random_graphs_match_the_reference_destroy() {
        for seed in 1..=1500u64 {
            let reference = run_random_graph(seed, destroy_old);
            let fused = run_random_graph(seed, |value| unsafe { thaw_json_destroy(value) });
            assert_eq!(reference, fused, "seed {seed}");
        }
    }

    /// (survivors after the root destroy, host releases then, lease releases then, survivors at the end, host
    /// releases at the end, lease releases at the end)
    type Outcome = (Vec<bool>, (usize, usize), Vec<bool>, (usize, usize));

    fn run_random_graph(seed: u64, destroy: impl Fn(*mut Value)) -> Outcome {
        let mut state = seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1;
        let mut next = move |bound: usize| {
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            (state % bound as u64) as usize
        };
        reset_counts();
        let count = 2 + next(14);
        let nodes: Vec<Slot> = (0..count)
            .map(|index| match next(5) {
                0 => array(),
                1 if index > 0 => Value::shared_object_with_lease(Fields::new(), Some(lease())),
                _ => object(),
            })
            .collect();
        let alive: Vec<_> = nodes.iter().map(|node| weak_of(node)).collect();
        let shape = next(3);
        let mut children = vec![Vec::new(); count];
        for (index, parent) in nodes.iter().enumerate() {
            for edge in 0..next(4) {
                let target = match shape {
                    // a tree: children only with larger indices, sometimes shared
                    0 if index + 1 < count => index + 1 + next(count - index - 1),
                    0 => continue,
                    _ => next(count),
                };
                set(parent, &format!("k{edge}"), (*nodes[target]).clone());
                children[index].push(target);
            }
            if next(4) == 0 {
                set(parent, "h", host(index as u64));
            }
        }
        let mut outside = Vec::new();
        let mut owned = vec![false; count];
        owned[0] = true;
        for (index, node) in nodes.iter().enumerate().skip(1) {
            if next(4) == 0 {
                outside.push(leak((**node).clone()));
                owned[index] = true;
            }
        }
        // a node nothing reachable owns could only be a leak by construction (a cycle with no Json owner at all)
        let mut reached = owned.clone();
        let mut work: Vec<usize> = (0..count).filter(|index| owned[*index]).collect();
        while let Some(index) = work.pop() {
            for &child in &children[index] {
                if !reached[child] {
                    reached[child] = true;
                    work.push(child);
                }
            }
        }
        for (index, node) in nodes.iter().enumerate() {
            if !reached[index] {
                outside.push(leak((**node).clone()));
            }
        }
        let root = leak((*nodes[0]).clone());
        drop(nodes);
        destroy(root);
        let after_root = (alive.iter().map(|alive| alive()).collect(), counts());
        for pointer in outside {
            destroy(pointer);
        }
        let end = (
            alive.iter().map(|alive| alive()).collect::<Vec<_>>(),
            counts(),
        );
        assert!(
            end.0.iter().all(|alive| !alive),
            "seed {seed}: a node leaked: shape {shape} children {children:?} owned {owned:?} alive {:?}",
            end.0
        );
        (after_root.0, after_root.1, end.0, end.1)
    }
}

#[cfg(test)]
mod lazy_walk_tests {
    use super::*;

    thread_local! {
        static NOOP: Cell<u8> = const { Cell::new(0) };
    }

    extern "C" fn no_release(_handle: u64) -> u8 {
        NOOP.with(|c| c.set(1));
        1
    }

    extern "C" fn no_lease_release(_reference: u64) -> u8 {
        1
    }

    /// The walk before it became lazy, kept as the oracle.
    fn is_unshared_tree_reference(root: &Value) -> bool {
        if PROTOTYPES.with(|table| !table.borrow().is_empty()) {
            return false;
        }
        let root_identity = object_identity_key(root);
        let mut stack = vec![(root, true)];
        while let Some((value, is_root)) = stack.pop() {
            match value {
                Value::Array(items) => {
                    let count = Rc::strong_count(items);
                    let back = !is_root && Some(Rc::as_ptr(items) as usize) == root_identity;
                    if (!is_root && count != 1) || back || items.napi_lease.borrow().is_some() {
                        return false;
                    }
                    stack.extend(
                        unsafe { &*items.get() }
                            .iter()
                            .map(|child| (&**child, false)),
                    );
                }
                Value::Object(fields) => {
                    let count = Rc::strong_count(fields);
                    let back = !is_root && Some(Rc::as_ptr(fields) as usize) == root_identity;
                    if (!is_root && count != 1) || back || fields.napi_lease.borrow().is_some() {
                        return false;
                    }
                    stack.extend(
                        unsafe { &*fields.get() }
                            .values()
                            .map(|child| (&**child, false)),
                    );
                }
                Value::Host(_) => return false,
                _ => {}
            }
        }
        true
    }

    fn container(array: bool, leased: bool) -> Value {
        let lease = leased.then(|| {
            Rc::new(NapiLease {
                handle: 1,
                reference: 1,
                release: no_lease_release,
            })
        });
        if array {
            let value = Value::shared_array(Vec::new());
            if let Value::Array(items) = &value {
                *items.napi_lease.borrow_mut() = lease;
            }
            value
        } else {
            Value::shared_object_with_lease(Fields::new(), lease)
        }
    }

    fn add(parent: &Value, key: usize, child: Value) {
        match parent {
            Value::Object(fields) => {
                shared_object_ref_mut(fields)
                    .insert(format!("k{key}").into_bytes(), (child).into());
            }
            Value::Array(items) => shared_array_ref_mut(items).push((child).into()),
            _ => unreachable!(),
        }
    }

    fn agree(root: &Value, what: &str) {
        assert_eq!(
            is_unshared_tree(root),
            is_unshared_tree_reference(root),
            "{what}"
        );
    }

    #[test]
    fn random_graphs_agree_with_the_reference_walk() {
        for seed in 1..=3000u64 {
            let mut state = seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1;
            let mut next = move |bound: usize| {
                state ^= state << 13;
                state ^= state >> 7;
                state ^= state << 17;
                (state % bound as u64) as usize
            };
            let count = 1 + next(12);
            let nodes: Vec<Slot> = (0..count)
                .map(|_| container(next(2) == 0, next(8) == 0))
                .collect();
            // 0: tree (children after parents), 1: DAG/aliases and cycles anywhere
            let shape = next(2);
            let mut held = Vec::new();
            for (index, parent) in nodes.iter().enumerate() {
                for edge in 0..next(4) {
                    let target = if shape == 0 {
                        if index + 1 >= count {
                            continue;
                        }
                        index + 1 + next(count - index - 1)
                    } else {
                        next(count)
                    };
                    add(parent, edge, (*nodes[target]).clone());
                }
                match next(6) {
                    0 => add(
                        parent,
                        99,
                        Value::Host(Rc::new(HostLease {
                            handle: 1,
                            release: no_release,
                            error_frame: Default::default(),
                        })),
                    ),
                    1 => add(parent, 98, Value::String("s".into())),
                    2 => add(parent, 97, Value::Null),
                    _ => {}
                }
            }
            // outside owners make some containers shared
            for node in &nodes {
                if next(4) == 0 {
                    held.push(node.clone());
                }
            }
            for (index, node) in nodes.iter().enumerate() {
                agree(node, &format!("seed {seed} node {index}"));
            }
            // sever so nothing leaks into later seeds
            for node in &nodes {
                match &**node {
                    Value::Array(items) => shared_array_ref_mut(items).clear(),
                    Value::Object(fields) => shared_object_ref_mut(fields).clear(),
                    _ => {}
                }
            }
            drop(held);
        }
    }

    #[test]
    fn prototype_entries_keep_the_walk_false() {
        let object = container(false, false);
        let prototype = container(false, false);
        let handle = Rc::into_raw(Rc::<Value>::new(object.clone())).cast_mut();
        let proto = Rc::into_raw(Rc::<Value>::new(prototype)).cast_mut();
        unsafe { thaw_json_set_prototype(handle, proto) };
        assert!(!is_unshared_tree(&object));
        assert!(!is_unshared_tree_reference(&object));
        unsafe {
            thaw_json_destroy(handle);
            thaw_json_destroy(proto);
        }
    }

    /// A root whose only shared child comes first in iteration order is the walk's worst case: it scans everything
    /// (as before, minus the eager queueing) and must still answer exactly like the reference.
    #[test]
    fn the_shared_child_first_in_order_is_still_found() {
        for n in [1usize, 2, 100, 5000] {
            let root = container(true, false);
            let first = container(false, false);
            let outside = first.clone();
            add(&root, 0, first);
            for i in 1..n {
                add(&root, i, container(false, false));
            }
            agree(&root, "first shared");
            assert!(!is_unshared_tree(&root));
            drop(outside);
            assert!(is_unshared_tree(&root));
            agree(&root, "none shared");
        }
    }

    /// Timing of the worst case against the reference, printed with --nocapture (not asserted).
    #[test]
    #[ignore = "measurement"]
    fn worst_case_cost() {
        let n = 40_000;
        let root = container(true, false);
        let first = container(false, false);
        let _outside = first.clone();
        add(&root, 0, first);
        for i in 1..n {
            add(&root, i, container(false, false));
        }
        for (name, f) in [
            (
                "reference",
                is_unshared_tree_reference as fn(&Value) -> bool,
            ),
            ("lazy", is_unshared_tree as fn(&Value) -> bool),
        ] {
            let start = std::time::Instant::now();
            for _ in 0..200 {
                assert!(!std::hint::black_box(f(&root)));
            }
            eprintln!("{name}: {:?} per call", start.elapsed() / 200);
        }
        // last-child shared (the benchmark's shape)
        let root = container(true, false);
        for i in 1..n {
            add(&root, i, container(false, false));
        }
        let last = container(false, false);
        let _outside = last.clone();
        add(&root, 0, last);
        for (name, f) in [
            (
                "reference",
                is_unshared_tree_reference as fn(&Value) -> bool,
            ),
            ("lazy", is_unshared_tree as fn(&Value) -> bool),
        ] {
            let start = std::time::Instant::now();
            for _ in 0..200 {
                assert!(!std::hint::black_box(f(&root)));
            }
            eprintln!("last-shared {name}: {:?} per call", start.elapsed() / 200);
        }
    }
}

#[cfg(test)]
mod bytes_pin_tests {
    use super::*;

    #[test]
    fn a_pinned_store_is_released_by_unpin_and_unknown_ids_are_ignored() {
        let before = thaw_bytes_pin_count();
        // A fake record: the pin table never dereferences it.
        let bytes = Rc::new(BytesRef {
            record: 0x1000 as *const u8,
            _root: thaw_arena::ArenaRoot::new(0x1000),
            typed: 0,
        });
        let first = pin_bytes(&bytes);
        let second = pin_bytes(&bytes);
        assert_ne!(first, second);
        assert_eq!(thaw_bytes_pin_count(), before + 2);
        thaw_bytes_unpin(first);
        assert_eq!(thaw_bytes_pin_count(), before + 1);
        thaw_bytes_unpin(first);
        thaw_bytes_unpin(u64::MAX);
        assert_eq!(
            thaw_bytes_pin_count(),
            before + 1,
            "a repeated or unknown id changes nothing"
        );
        thaw_bytes_unpin(second);
        assert_eq!(thaw_bytes_pin_count(), before);
        assert_eq!(Rc::strong_count(&bytes), 1);
    }
}

/// IEEE half precision bits as a number.
fn half_bits_to_f64(bits: u16) -> f64 {
    let sign = if bits & 0x8000 != 0 { -1.0 } else { 1.0 };
    let exponent = i32::from((bits >> 10) & 31);
    let mantissa = f64::from(bits & 1023);
    sign * match exponent {
        0 => mantissa * 2f64.powi(-24),
        31 if mantissa == 0.0 => f64::INFINITY,
        31 => f64::NAN,
        _ => (1.0 + mantissa / 1024.0) * 2f64.powi(exponent - 15),
    }
}

#[cfg(test)]
mod own_number_tests {
    use super::*;

    #[test]
    fn only_an_own_numeric_field_of_a_plain_object_is_answered() {
        let object = leak(serde_json_object_for_test());
        let read = |key: &str| {
            let key = std::ffi::CString::new(key).unwrap();
            thaw_json_own_number(object, key.as_ptr(), key.as_bytes().len())
        };
        assert_eq!(read("a"), 2.0);
        assert!(read("text").is_nan() && read("missing").is_nan() && read("length").is_nan());
        unsafe { thaw_json_destroy(object) };
    }

    fn serde_json_object_for_test() -> Value {
        let text = c"{\"a\":2,\"text\":\"x\",\"length\":5}";
        let parsed = thaw_json_parse(text.as_ptr());
        unsafe { consume_owned_json_value(parsed) }
    }
}
