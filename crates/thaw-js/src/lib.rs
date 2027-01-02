//! EXPERIMENTAL: prototype of milestones M0/M1 of the Thaw-native JavaScript runtime
//! (design: `/home/fedora/work/thaw-tmp/designs/js-runtime/design.md`).
//!
//! A tree-walking evaluator over the SWC AST produced by `thaw-parser`, for an ES5-plus
//! subset (functions/closures, objects with accessors, arrays, prototypes, `new`, exceptions,
//! loops, destructuring, regular expressions via `regress`, `arguments`, a good part of the
//! ES5 builtins) and a CommonJS loader for registry bundles ([`host::Package`]). Anything
//! outside the subset yields [`Ctl::Unsupported`] with the feature name that
//! [`scan`] also reports, so routing can be decided before running. Nothing here is wired
//! into the compiler by default.
//!
//! Simplifications (each is a known ceiling, upgrade path in the design doc):
//! * strings are `Rc<str>` (UTF-8, indices count chars), not Thaw's arena WTF-8 strings;
//! * properties are an insertion-ordered `Vec` with linear lookup (no shapes/atoms/ICs);
//! * scopes are `HashMap` chains (no slot resolution), no TDZ;
//! * integer-keyed object properties are not ordered first; arrays have no holes.

use std::cell::{Cell, OnceCell, Ref, RefCell, RefMut};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::rc::{Rc, Weak};
#[cfg(test)]
use thaw_runtime as _;
#[cfg(test)]
use thaw_std as _;

use classes::ClassInfo;
use strict::Refusal;
use swc_ecma_visit::{Visit, VisitWith};
use thaw_parser::ast as a;

mod atomics;
mod bigint;
mod buffer;
mod builtin_table;
mod builtins;
mod call_frames;
mod child;
mod child_natives;
mod classes;
mod cpu_profile;
mod decorators;
mod jsstr;
pub mod mem_trace;
mod profile;
mod propic;
mod regexp_statics;
pub use jsstr::JsStr;

/// The engine's stored form of external text: a real `U+10F800..` code point becomes two lone chars.
pub fn builtins_from_scalar(s: &str) -> String {
    builtins::from_scalar(s).into_owned()
}
mod co;
mod co_stack;
mod co_thread;
mod collections;
mod compile;
#[allow(dead_code)] // not wired into co.rs yet (PR 3 of plan-q9-coroutines)
mod costack;
mod date;
mod dns;
mod esm;
mod esm_link;
pub mod esm_live;
mod esm_loader;
mod eventloop;
mod extras;
mod gc;
mod gc_registry;
mod generators;
mod heap_limit;
mod heapsnap;
mod hexcodec;
mod hints;
mod hpack;
mod lazy_body;
use lazy_body::{
    lazy_bodies_on, lazy_body_in, lazy_stmts, lazy_verify_on, parse_lazy_body, verify_lazy_body,
};
mod fs_native;
pub mod host;
#[cfg(feature = "intl")]
mod intl;
mod ipc;
mod json;
mod layout;
mod napi_bridge;
mod napi_eval;
mod napi_graph;
mod napi_ops;
mod napi_props;
mod napi_symbols;
mod napi_weak;
mod net;
mod net_bindings;
#[cfg(feature = "node-crypto")]
mod node_crypto;
#[cfg(not(feature = "node-crypto"))]
#[path = "node_crypto_off.rs"]
mod node_crypto;
mod numfmt;
mod os_native;
mod private_names;
mod process_env;
mod process_events;
mod process_members;
mod procstate;
mod proxy;
mod reflect;
pub mod scan;
pub mod scan_names;
mod shared_globals;
mod stdin_native;
mod strict;
mod symbol_table;
mod sys;
mod sysio;
pub(crate) use sysio::q;
#[cfg(feature = "temporal")]
mod temporal;
#[cfg(not(feature = "temporal"))]
#[path = "temporal_off.rs"]
mod temporal;
#[cfg(feature = "tls")]
mod tls;
#[cfg(not(feature = "tls"))]
#[path = "tls_off.rs"]
mod tls;
#[cfg(feature = "tls")]
mod tls_bindings;
mod typed;
mod weak;
pub(crate) use typed::TypedKey;
#[cfg(feature = "sqlite")]
mod sqlite;
mod udp;
mod uri;
mod url;
mod vm;
#[path = "web/abort.rs"]
mod web_abort;
#[path = "web/async_hooks.rs"]
mod web_async_hooks;
#[path = "web/blob.rs"]
mod web_blob;
#[path = "web/console.rs"]
mod web_console;
#[path = "web/crypto.rs"]
mod web_crypto;
#[path = "web/dom_exception.rs"]
mod web_dom_exception;
#[path = "web/event_target.rs"]
mod web_event_target;
#[path = "web/fetch.rs"]
mod web_fetch;
#[path = "web/headers.rs"]
mod web_headers;
#[path = "web/http_native.rs"]
mod web_http_native;
#[path = "web/messaging.rs"]
mod web_messaging;
#[path = "web/napi_proxy.rs"]
mod web_napi_proxy;
#[path = "web/navigator.rs"]
mod web_navigator;
#[path = "web/performance.rs"]
mod web_performance;
#[path = "web/streams.rs"]
mod web_streams;
#[path = "web/test_mock_timers.rs"]
mod web_test_mock_timers;
#[path = "web/text_codec.rs"]
mod web_text_codec;
#[path = "web/wasm.rs"]
mod web_wasm;
#[cfg(feature = "wasm")]
#[path = "web/wasm_natives.rs"]
mod web_wasm_natives;
#[cfg(all(test, feature = "wasm"))]
#[path = "web/wasm_tests.rs"]
mod web_wasm_tests;
#[path = "web/websocket.rs"]
mod web_websocket;
#[path = "web/worker_stream.rs"]
mod web_worker_stream;
#[path = "web/worker_threads.rs"]
mod web_worker_threads;
#[path = "web/worker_wire.rs"]
mod web_worker_wire;
mod worker;
#[cfg(feature = "zlib")]
mod zlib;
#[cfg(not(feature = "zlib"))]
#[path = "zlib_off.rs"]
mod zlib;

/// Feature names (as reported by [`scan`] and [`Ctl::Unsupported`]) the evaluator runs.
pub const SUPPORTED_FEATURES: &[&str] = &[
    "regexp",
    "destructuring",
    "arguments",
    "accessor",
    "object-spread",
    "class",
    "super",
    "optional-chaining",
    "async",
    "await",
    "tagged-template",
    "static-block",
    "generator",
    "yield",
    "bigint",
    "private-name",
    "new.target",
];

const MAX_DEPTH: usize = 100;

/// The message of a stack overflow, as Node and V8 word it (`RangeError`).
pub(crate) const STACK_OVERFLOW: &str = "Maximum call stack size exceeded";

/// Deepest bracket nesting the parser is given. swc and regress recurse once per level, and a level costs
/// several KB of stack in a debug build, so this is what a 64 MiB worker thread can take. Node accepts about 3000.
const MAX_NEST: usize = 2000;
/// Nested error builds before `throw_error` falls back to a plain string (stops a throwing error constructor).
const MAX_ERROR_NEST: usize = 4;
/// Dense storage ceiling for one array (24 bytes per slot, so about 1.6 GB at the ceiling). A length or an
/// index at or past it makes the array exotic (see `SparseArr`) instead of allocating.
pub(crate) const MAX_DENSE_ARRAY_LEN: usize = 1 << 26;

/// An exotic array's `length` and its elements that are not plain dense slots. `elems` holds every index past
/// the dense slots (plain data, `set_sparse_elem`) and every index whose dense slot is a hole because the element
/// is an accessor or has non-default attributes (`put_elem`, invariant: a non-hole dense slot has no entry).
#[derive(Default)]
pub(crate) struct SparseArr {
    pub(crate) len: u32,
    pub(crate) elems: BTreeMap<u32, Elem>,
}

/// An element kept in the side table: an accessor, or a data element whose attributes are not the defaults.
#[derive(Clone)]
pub(crate) struct Elem {
    pub(crate) slot: Slot,
    pub(crate) enumerable: bool,
    pub(crate) writable: bool,
    pub(crate) configurable: bool,
}

impl Elem {
    fn data(v: Value) -> Elem {
        Elem {
            slot: Slot::Data(v),
            enumerable: true,
            writable: true,
            configurable: true,
        }
    }

    /// The values a GC edge must reach: the data value, or the getter and setter.
    pub(crate) fn into_values(self) -> Vec<Value> {
        match self.slot {
            Slot::Data(v) => vec![v],
            Slot::Accessor { get, set } => get.into_iter().chain(set).map(|v| *v).collect(),
            Slot::LazyProto { .. } => Vec::new(),
        }
    }
}

/// The side-table entry of element `i` of array `o` whose dense slots are `items`, when element `i` is not a
/// non-hole dense slot (a hole with an entry, or a sparse tail entry).
pub(crate) fn array_entry(o: &ObjData, items: &[Value], i: usize) -> Option<Elem> {
    if matches!(items.get(i), Some(v) if !matches!(v, Value::Hole)) {
        return None;
    }
    let key = u32::try_from(i).ok()?;
    o.sparse.get()?.borrow().elems.get(&key).cloned()
}

/// The present element `i` of array `o` whose dense slots are `items`, as a data value: a non-hole dense slot,
/// or a data entry. An accessor entry is not a value here (`array_entry`).
pub(crate) fn array_elem(o: &ObjData, items: &[Value], i: usize) -> Option<Value> {
    match items.get(i) {
        Some(Value::Hole) | None => match array_entry(o, items, i)?.slot {
            Slot::Data(v) => Some(v),
            _ => None,
        },
        Some(v) => Some(v.clone()),
    }
}

/// True when element `i` of array `o` is present, as a value or as an accessor.
pub(crate) fn array_has_index(o: &ObjData, items: &[Value], i: usize) -> bool {
    array_elem(o, items, i).is_some() || array_entry(o, items, i).is_some()
}

/// True for an exotic array with any side-table entry (its tail or an accessor/attribute element).
pub(crate) fn array_has_elems(o: &ObjData) -> bool {
    o.sparse.get().is_some_and(|s| !s.borrow().elems.is_empty())
}

/// True when the dense slots of array `o` alone do not hold its elements (a sparse tail or a side-table
/// element): a dense snapshot of it is wrong, so a builtin reads it live or fails closed on it.
pub(crate) fn array_snapshot_unsafe(o: &ObjData) -> bool {
    array_has_sparse_tail(o) || array_has_elems(o)
}

/// Stores element `i` of array `o` in the side table as `e` (its dense slot, if any, becomes a hole), growing
/// `length` to cover it. The caller holds no borrow of `o`'s kind.
pub(crate) fn put_elem(o: &ObjData, i: u32, e: Elem) {
    let dense = match &mut *o.kind.borrow_mut() {
        Kind::Array(items) => {
            if let Some(slot) = items.get_mut(i as usize) {
                *slot = Value::Hole;
            }
            items.len()
        }
        _ => 0,
    };
    let mut s = o.sparse.get_or_init(Default::default).borrow_mut();
    s.len = s.len.max(dense as u32).max(i + 1);
    s.elems.insert(i, e);
}

/// The `length` of array `o` whose dense slots number `dense`.
pub(crate) fn array_length(o: &ObjData, dense: usize) -> f64 {
    match o.sparse.get() {
        Some(s) => s.borrow().len as f64,
        None => dense as f64,
    }
}

/// True for an exotic array whose `length` is past its dense slots (a sparse tail, or a bare length past them).
pub(crate) fn array_has_sparse_tail(o: &ObjData) -> bool {
    let dense = match &*o.kind.borrow() {
        Kind::Array(items) => items.len(),
        _ => return false,
    };
    o.is_exotic() && array_length(o, dense) != dense as f64
}

/// Makes array `o` exotic (if it is not yet) with `length` `len`, dropping sparse entries at `len` and past it.
/// The caller has already cut the dense slots down to `len` when it shrinks.
pub(crate) fn set_exotic_len(o: &ObjData, len: u32) {
    let mut s = o.sparse.get_or_init(Default::default).borrow_mut();
    s.elems.retain(|k, _| *k < len);
    s.len = len;
}

/// Stores the sparse entry `i` of exotic array `o`, growing its `length` to cover it.
pub(crate) fn set_sparse_elem(o: &ObjData, i: u32, value: Value) {
    let mut s = o.sparse.get_or_init(Default::default).borrow_mut();
    s.len = s.len.max(i + 1);
    s.elems.insert(i, Elem::data(value));
}

#[derive(Clone)]
pub enum Value {
    Undefined,
    Null,
    Bool(bool),
    Number(f64),
    Str(JsStr),
    BigInt(Rc<num_bigint::BigInt>),
    Object(Obj),
    /// An empty array slot (`[1,,3]`, `new Array(3)`, `delete a[i]`). Only ever stored inside
    /// `Kind::Array`; every read path maps it to `undefined`.
    Hole,
}

pub type Obj = Rc<ObjData>;

impl Value {
    /// Drops the values of `v`, calling the drop glue only for the variants that own something: most slots and
    /// arguments hold numbers or `undefined`, and the glue is an out-of-line call per element.
    #[inline]
    pub(crate) fn clear_all(v: &mut Vec<Value>) {
        while let Some(x) = v.pop() {
            match x {
                Value::Undefined
                | Value::Null
                | Value::Bool(_)
                | Value::Number(_)
                | Value::Hole => std::mem::forget(x),
                x => drop(x),
            }
        }
    }
}

/// An array slot as seen by user code: holes read as `undefined`.
pub(crate) fn unhole(v: Option<&Value>) -> Value {
    match v {
        None | Some(Value::Hole) => Value::Undefined,
        Some(v) => v.clone(),
    }
}

pub struct ObjData {
    /// Own properties in insertion order. Read it through `props()` when a slot's value matters;
    /// `raw_props` is for key, position and flag readers (a `LazyProto` placeholder has the flags
    /// of the real `prototype`).
    raw_props: PropVec,
    /// Set while a `Slot::LazyProto` placeholder may be in `raw_props`.
    lazy_proto: Cell<bool>,
    /// A closure from a prelude that Node implements natively: `toString` prints `[native code]`.
    native_text: Cell<bool>,
    /// A native on `Object.prototype`: it receives a wrapper object itself, never its wrapped primitive.
    raw_this: Cell<bool>,
    /// The `Error.prototype` of some realm: an object whose chain reaches one is an error (`is_error_instance`).
    /// 1 for `Error.prototype`; 2 for a NativeError prototype, which is an ordinary object itself.
    error_proto: Cell<u8>,
    /// Made by an Error constructor ([[ErrorData]]): stays an error after its prototype changes (`util.types`).
    error_instance: Cell<bool>,
    /// An `arguments` object (class tag `Arguments`).
    arguments_obj: Cell<bool>,
    /// A sloppy `arguments` object whose indices alias parameters: the hidden `@@argmap` property holds a `Kind::ArgMap`.
    args_mapped: Cell<bool>,
    proto: RefCell<Option<Obj>>,
    kind: RefCell<Kind>,
    frozen: Cell<bool>,
    /// An array's `length` made non-writable (`defineProperty(a, 'length', {writable: false})`).
    len_ro: Cell<bool>,
    /// 0 extensible, 1 non-extensible (`preventExtensions`), 2 sealed.
    ext: Cell<u8>,
    /// An array with a sparse tail: the cell holds its `length` and its elements past the dense slots. Set once
    /// and never cleared (`is_exotic`); an ordinary array keeps `length` = dense slots and the cell empty. One
    /// pointer wide, so an ordinary object's record does not grow past one word for this.
    sparse: OnceCell<Box<RefCell<SparseArr>>>,
    /// Weak-collection entries keyed by this object (`weak.rs`): value per WeakMap token, owned by the key.
    weak: weak::WeakTable,
    /// Bytes this object has charged to the heap limit (`heap_limit`); credited back when it drops.
    // ponytail: u32 (saturating) keeps ObjData one word smaller; an object past 4 GB under-credits. Widen if that matters.
    charged: Cell<u32>,
    /// `realm_id` of the vm realm that made this native function (0: the host or unknown): see `vm::call_native_in`.
    realm_tag: Cell<u16>,
    /// Created as a closure (`Kind::Closure`), so `mem_trace` counts it as one (kind may change later).
    closure_counted: bool,
    /// Index in the `gc_registry` object list, or `gc_registry::NONE`.
    reg_idx: Cell<u32>,
    /// An object a native addon holds a finalizable reference to (`napi_weak`): its drop queues the release.
    watched: Cell<bool>,
    /// Bit 0 `name`, bit 1 `length`: a closure's synthesized own key that was `delete`d (no real `Prop` to remove).
    /// Bit 4 (`CROSSED_BIT`, on a Symbol only, which is never a closure): its native text was handed to compiled code
    /// (`symbol_table::mark_crossed`), so that text may be kept forever and the symbol is never swept from the id
    /// table. Kept in this byte so `ObjData` stays at its pinned size.
    fn_gone: Cell<u8>,
    /// a builtin method / namespace function (the table says it has no `prototype`): no [[Construct]]
    pub(crate) no_ctor: Cell<bool>,
}

const CROSSED_BIT: u8 = 0x10;

impl ObjData {
    pub(crate) fn set_watched(&self) {
        self.watched.set(true);
    }
}

thread_local! {
    static DROPPING_OBJECTS: Cell<bool> = const { Cell::new(false) };
    static DEFERRED_OBJECTS: RefCell<Vec<Obj>> = const { RefCell::new(Vec::new()) };
}

/// Moves the uniquely owned objects out of `self`'s own property values and array elements, so a deep chain
/// (`{a:{a:..}}`, 100000 levels) is released by a loop instead of by recursive drop glue overflowing the stack.
fn take_owned_children(data: &mut ObjData) -> Vec<Obj> {
    fn take(value: &mut Value, out: &mut Vec<Obj>) {
        if matches!(value, Value::Object(o) if Rc::strong_count(o) == 1) {
            if let Value::Object(o) = std::mem::replace(value, Value::Undefined) {
                out.push(o);
            }
        }
    }
    let mut out = Vec::new();
    for prop in data.raw_props.v.get_mut().iter_mut() {
        if let Slot::Data(value) = &mut prop.slot {
            take(value, &mut out);
        }
    }
    if let Kind::Array(items) = data.kind.get_mut() {
        items.iter_mut().for_each(|value| take(value, &mut out));
    }
    out
}

impl Drop for ObjData {
    fn drop(&mut self) {
        let mut children = take_owned_children(self);
        if !children.is_empty() {
            if DROPPING_OBJECTS.with(|flag| flag.replace(true)) {
                // Inside the draining loop below: hand the children to it.
                let _ = DEFERRED_OBJECTS.try_with(|queue| queue.borrow_mut().append(&mut children));
            } else {
                while let Some(child) = children.pop() {
                    drop(child);
                    let _ =
                        DEFERRED_OBJECTS.try_with(|queue| children.append(&mut queue.borrow_mut()));
                }
                DROPPING_OBJECTS.with(|flag| flag.set(false));
            }
        }
        heap_limit::credit(self.charged.get() as usize);
        crate::mem_trace::obj_dropped(self.closure_counted);
        gc_registry::unregister_obj(self);
        if self.watched.get() {
            napi_weak::died(self as *const ObjData as usize);
        }
    }
}

/// Charges (or credits) the change in a slot table's capacity: `elem` bytes per slot, `before` and `after` the
/// capacity around one mutation of `o`'s array slots or property slots. It only touches `o.charged` and the heap
/// counter, so it may run while `o.kind` is mutably borrowed. A no-op unless a heap limit is on (`heap_limit`).
pub(crate) fn grow_slots(o: &ObjData, elem: usize, before: usize, after: usize) {
    if !heap_limit::enabled() || before == after {
        return;
    }
    if after > before {
        let n = heap_limit::charge(elem * (after - before));
        o.charged.set(
            o.charged
                .get()
                .saturating_add(n.min(u32::MAX as usize) as u32),
        );
    } else {
        let n = elem * (before - after);
        heap_limit::credit(n);
        o.charged.set(
            o.charged
                .get()
                .saturating_sub(n.min(u32::MAX as usize) as u32),
        );
    }
}

/// The estimated bytes of one object: its record, its array slot capacity and its property slot capacity. This is the
/// one formula behind both `account` (the resourceLimits charge) and `__thaw_memory_usage` (the v8 figures). Not
/// counted: the strings, closures and scopes it refers to, Map and Set tables, ArrayBuffer bytes and data held by
/// natives. ponytail: capacity-based estimate, not V8's heap; a `Value` is larger than a V8 slot.
pub(crate) fn estimate_bytes(o: &ObjData) -> usize {
    let slots = match &*o.kind.borrow() {
        Kind::Array(items) => std::mem::size_of::<Value>() * items.capacity(),
        _ => 0,
    };
    let props = std::mem::size_of::<Prop>() * o.raw_props.borrow().capacity();
    std::mem::size_of::<ObjData>() + slots + props
}

/// Recomputes `o`'s estimated size (the object record, its array slots, its property slots) and charges or credits
/// the change since its last `account`/`grow_slots`. Call it where no borrow of `o.kind` is live. A no-op unless a
/// heap limit is on (see `heap_limit`).
pub(crate) fn account(o: &ObjData) {
    if !heap_limit::enabled() {
        return;
    }
    let now = estimate_bytes(o);
    let before = o.charged.replace(now.min(u32::MAX as usize) as u32) as usize;
    if now > before {
        heap_limit::charge(now - before);
    } else {
        heap_limit::credit(before - now);
    }
}

/// Objects with fewer properties than this are searched linearly.
const INDEX_MIN: usize = 24;

impl ObjData {
    /// True for an exotic array: its sparse cell was ever set (`set_exotic_len` / `set_sparse_elem`).
    pub(crate) fn is_exotic(&self) -> bool {
        self.sparse.get().is_some()
    }

    /// Writability of an array's `length`: frozen or made read-only both clear it.
    fn len_writable(&self) -> bool {
        !self.frozen.get() && !self.len_ro.get()
    }

    /// The own property table with a pending lazy `prototype` materialised first.
    pub(crate) fn props(&self) -> &PropVec {
        self.force_lazy();
        self.sync_mapped(None);
        &self.raw_props
    }

    /// Materialise the lazy `prototype` when `key` is that key (the only key a placeholder sits on).
    pub(crate) fn force_key(&self, key: &str) {
        if key == "prototype" {
            self.force_lazy();
        }
        if self.args_mapped.get() {
            self.sync_mapped(Some(key));
        }
    }

    /// The `ArgMap` holder of a mapped arguments object.
    fn argmap(&self) -> Option<Obj> {
        let i = self.position_raw("@@argmap")?;
        match &self.raw_props.v.try_borrow().ok()?[i].slot {
            Slot::Data(Value::Object(m)) => Some(m.clone()),
            _ => None,
        }
    }

    /// The parameter name index `key` is mapped to, with the map's frame.
    fn args_slot(&self, key: &str) -> Option<(Rc<Scope>, Rc<str>)> {
        if !self.args_mapped.get() {
            return None;
        }
        let i = array_index(key)?;
        let m = self.argmap()?;
        let Kind::ArgMap(map) = &*m.kind.borrow() else {
            return None;
        };
        let name = map.names.borrow().get(i)?.clone()?;
        Some((map.frame.clone(), name))
    }

    /// Whether index `key` still aliases its parameter.
    pub(crate) fn args_is_mapped(&self, key: &str) -> bool {
        self.args_slot(key).is_some()
    }

    /// The aliased parameter's current value.
    pub(crate) fn args_param_value(&self, key: &str) -> Option<Value> {
        let (frame, name) = self.args_slot(key)?;
        let v = frame.vars.borrow().get(&name).map(|b| b.value.clone());
        v
    }

    /// `[[Set]]` on a mapped index writes the parameter too.
    pub(crate) fn args_write(&self, key: &str, v: &Value) {
        if let Some((frame, name)) = self.args_slot(key) {
            if let Some(b) = frame.vars.borrow_mut().get_mut(&name) {
                b.value = v.clone();
            }
        }
    }

    /// Removes the alias of index `key` (delete, accessor or `writable: false` define).
    pub(crate) fn args_unmap(&self, key: &str) {
        let (Some(i), Some(m)) = (array_index(key), self.argmap()) else {
            return;
        };
        let kind = m.kind.borrow();
        if let Kind::ArgMap(map) = &*kind {
            if let Some(n) = map.names.borrow_mut().get_mut(i) {
                *n = None;
            }
        }
    }

    /// A parameter written since the last read shows through the property: copies the binding's current value into the
    /// own data property of `key` (`None`: every mapped index). A frozen object no longer follows its parameters.
    fn sync_mapped(&self, key: Option<&str>) {
        if !self.args_mapped.get() || self.frozen.get() {
            return;
        }
        let keys: Vec<String> = match key {
            Some(k) => vec![k.to_string()],
            None => {
                let Some(m) = self.argmap() else { return };
                let Kind::ArgMap(map) = &*m.kind.borrow() else {
                    return;
                };
                let n = map.names.borrow().len();
                (0..n).map(|i| i.to_string()).collect()
            }
        };
        for k in keys {
            let Some(v) = self.args_param_value(&k) else {
                continue;
            };
            let Some(pos) = self.position_raw(&k) else {
                continue;
            };
            if let Ok(mut props) = self.raw_props.v.try_borrow_mut() {
                if let Slot::Data(cur) = &mut props[pos].slot {
                    *cur = v;
                }
            }
        }
    }

    /// Replace a pending `LazyProto` with the object `closure_from_def` would have built eagerly:
    /// `{constructor: f}` inheriting from the realm's Object.prototype. The key stays at its index.
    pub(crate) fn force_lazy(&self) {
        if !self.lazy_proto.get() {
            return;
        }
        self.lazy_proto.set(false);
        let found = self
            .raw_props
            .borrow()
            .iter()
            .enumerate()
            .find_map(|(i, p)| match &p.slot {
                Slot::LazyProto { owner, parent } => Some((i, owner.clone(), parent.clone())),
                _ => None,
            });
        let Some((i, owner, parent)) = found else {
            return;
        };
        let f = owner
            .upgrade()
            .expect("a lazy prototype is only reached through its live function");
        let proto = new_obj(Some(parent), Kind::Plain);
        put_hidden(&proto, "constructor", Value::Object(f));
        self.raw_props.borrow_mut()[i].slot = Slot::Data(Value::Object(proto));
    }

    pub(crate) fn synth_gone(&self, key: &str) -> bool {
        self.fn_gone.get() & if key == "name" { 1 } else { 2 } != 0
    }

    pub(crate) fn is_crossed(&self) -> bool {
        self.fn_gone.get() & CROSSED_BIT != 0
    }

    pub(crate) fn set_crossed(&self) {
        self.fn_gone.set(self.fn_gone.get() | CROSSED_BIT);
    }

    pub(crate) fn mark_synth_gone(&self, key: &str) {
        self.fn_gone
            .set(self.fn_gone.get() | if key == "name" { 1 } else { 2 });
    }

    /// Position of own property `key` (pending deletions are compacted first, so the position indexes `raw_props`).
    fn position(&self, key: &str) -> Option<usize> {
        self.raw_props.compact();
        self.position_raw(key)
    }

    /// `position` over the physical vector: a pending-deletion tombstone is never found.
    fn position_raw(&self, key: &str) -> Option<usize> {
        let props = self.raw_props.v.borrow();
        if props.len() < INDEX_MIN {
            return props.iter().position(|p| &*p.key == key);
        }
        let mut idx = self.raw_props.index.borrow_mut();
        let index = idx.get_or_insert_with(|| KeyIndex::build(&props));
        index.map.get(key).copied()
    }

    /// Remove own property `key`, if present.
    pub(crate) fn remove_prop(&self, key: &str) {
        self.remove_prop_if(key, false);
    }

    /// Remove own property `key`; false (nothing removed) when `need_configurable` and it is not configurable.
    /// A large object only tombstones the slot, so a run of deletes is O(1) each; the next ordinary access
    /// to `raw_props` compacts (order of the survivors unchanged).
    pub(crate) fn remove_prop_if(&self, key: &str, need_configurable: bool) -> bool {
        let Some(i) = self.position_raw(key) else {
            return true;
        };
        self.raw_props.unstamp();
        let mut props = self.raw_props.v.borrow_mut();
        if need_configurable && !props[i].configurable {
            return false;
        }
        if props.len() < INDEX_MIN {
            props.remove(i);
            drop(props);
            *self.raw_props.index.borrow_mut() = None;
            return true;
        }
        let dead = std::mem::replace(
            &mut props[i],
            Prop {
                key: tomb(),
                slot: Slot::Data(Value::Undefined),
                enumerable: false,
                writable: false,
                configurable: false,
            },
        );
        drop(props);
        drop(dead);
        if let Some(index) = self.raw_props.index.borrow_mut().as_mut() {
            index.map.remove(key);
            index.tombstones = true;
        }
        true
    }
}

thread_local! {
    static TOMB: Rc<str> = Rc::from("\u{0}<deleted>");
}

/// The tombstone key; a fresh (never equal) one once the thread-local is gone, as objects drop at thread exit.
fn tomb() -> Rc<str> {
    TOMB.try_with(|t| t.clone())
        .unwrap_or_else(|_| Rc::from("\u{0}<gone>"))
}

/// Property key -> position in the property vector.
struct KeyIndex {
    map: FxMap<Rc<str>, usize>,
    /// A delete left a tombstone in the vector (here, not in `PropVec`, so `ObjData` keeps its size).
    tombstones: bool,
    /// V8's prototype validity cell, per object: a number no other key set has ever had, or 0. Every mutable
    /// borrow of the properties clears it (dropping the index does too), so an equal stamp means the same object
    /// with the same keys (`propic::set_fast`). Here for the same reason as `tombstones`.
    stamp: Cell<u32>,
}

impl KeyIndex {
    fn build(props: &[Prop]) -> Box<KeyIndex> {
        let tomb = tomb();
        Box::new(KeyIndex {
            map: props
                .iter()
                .enumerate()
                .filter(|(_, p)| !Rc::ptr_eq(&p.key, &tomb))
                .map(|(i, p)| (p.key.clone(), i))
                .collect(),
            tombstones: false,
            stamp: Cell::new(0),
        })
    }
}

thread_local! {
    static NEXT_STAMP: Cell<u32> = const { Cell::new(1) };
}

/// An object's own properties plus their key index. `delete` on a large object leaves a tombstone (see `compact`);
/// every `borrow*` compacts first, so readers never see one.
pub(crate) struct PropVec {
    v: RefCell<Vec<Prop>>,
    /// Key -> position in the vector, built lazily for objects with many properties (`None` = stale). Boxed: most
    /// objects never build one, so they pay one pointer here instead of a whole (empty) hash map.
    index: RefCell<Option<Box<KeyIndex>>>,
}

impl PropVec {
    fn new() -> Self {
        PropVec {
            v: RefCell::new(Vec::new()),
            index: RefCell::new(None),
        }
    }

    /// Only a delete on an indexed object leaves tombstones, so the test inlined into every access is one flag.
    #[inline(always)]
    fn compact(&self) {
        if matches!(self.index.try_borrow().as_deref(), Ok(Some(i)) if i.tombstones) {
            self.compact_slow();
        }
    }

    /// Stays pending while the vector is borrowed; the next access retries.
    fn compact_slow(&self) {
        let Ok(mut v) = self.v.try_borrow_mut() else {
            return;
        };
        if TOMB.try_with(|_| ()).is_ok() {
            let t = tomb();
            v.retain(|p| !Rc::ptr_eq(&p.key, &t));
            *self.index.borrow_mut() = None;
        }
    }

    pub(crate) fn borrow(&self) -> Ref<'_, Vec<Prop>> {
        self.compact();
        self.v.borrow()
    }

    pub(crate) fn borrow_mut(&self) -> RefMut<'_, Vec<Prop>> {
        self.compact();
        self.unstamp();
        self.v.borrow_mut()
    }

    pub(crate) fn try_borrow(&self) -> Result<Ref<'_, Vec<Prop>>, std::cell::BorrowError> {
        self.compact();
        self.v.try_borrow()
    }

    pub(crate) fn try_borrow_mut(
        &self,
    ) -> Result<RefMut<'_, Vec<Prop>>, std::cell::BorrowMutError> {
        self.compact();
        self.unstamp();
        self.v.try_borrow_mut()
    }

    #[inline(always)]
    fn unstamp(&self) {
        if let Ok(Some(i)) = self.index.try_borrow().as_deref() {
            i.stamp.set(0);
        }
    }

    /// The stamp the current key set already has, or 0.
    #[inline]
    fn cached_stamp(&self) -> u32 {
        match self.index.try_borrow().as_deref() {
            Ok(Some(i)) => i.stamp.get(),
            _ => 0,
        }
    }

    /// Give the current key set a stamp; 0 (never cache) once the numbers run out.
    fn stamp(&self) -> u32 {
        let (Ok(props), Ok(mut index)) = (self.v.try_borrow(), self.index.try_borrow_mut()) else {
            return 0;
        };
        let index = index.get_or_insert_with(|| KeyIndex::build(&props));
        if index.stamp.get() == 0 {
            index.stamp.set(NEXT_STAMP.with(|n| {
                let s = n.get();
                n.set(if s == 0 { 0 } else { s.wrapping_add(1) });
                s
            }));
        }
        index.stamp.get()
    }
}

#[derive(Clone)]
struct Prop {
    key: Rc<str>,
    slot: Slot,
    enumerable: bool,
    writable: bool,
    configurable: bool,
}

#[derive(Clone)]
enum Slot {
    Data(Value),
    /// Boxed so an accessor pair does not set `Slot` (and so `Prop`) to 48 bytes for the data properties that
    /// are nearly all of them.
    Accessor {
        get: Option<Box<Value>>,
        set: Option<Box<Value>>,
    },
    /// A plain function's `prototype` before its first use. `owner` is the function (a weak link, so
    /// no cycle) and `parent` the Object.prototype the materialised object inherits from.
    LazyProto {
        owner: Weak<ObjData>,
        parent: Obj,
    },
}

enum Kind {
    Plain,
    Array(Vec<Value>),
    Closure {
        def: Rc<FuncDef>,
        scope: Rc<Scope>,
    },
    Native(NativeFn),
    RegExp(Rc<regress::Regex>),
    /// The global object: property access is routed to the global scope's bindings.
    Global,
    // Boxed: the five payloads over 24 bytes (Map, Set, Promise, Typed, ArgMap) would set the size of every
    // object's `Kind`; an ordinary object, array or closure pays for one pointer instead.
    Map(Box<collections::MapData>),
    Set(Box<collections::SetData>),
    /// A `Map`/`Set` iterator (`keys()`, `values()`, `entries()`), live over its collection.
    CollIter(collections::CollIterData),
    Symbol {
        id: u64,
        desc: Option<Rc<str>>,
    },
    Promise(Box<eventloop::PromiseData>),
    Generator(Rc<generators::GenData>),
    Proxy(Rc<proxy::ProxyData>),
    ArrayBuffer(typed::Bytes),
    Typed(Box<typed::TypedArr>),
    /// `new Number(1)` / `new String('a')` / `new Boolean(true)`.
    Wrapper(Value),
    /// `JSON.rawJSON(text)`: serializes as `text` verbatim.
    RawJson(Rc<str>),
    /// The entries of one `Headers` (`web/headers.rs`).
    Headers(Box<web_headers::HeadersData>),
    /// Identity of one WeakMap/WeakSet (`weak.rs`).
    WeakToken(Rc<weak::WkTok>),
    /// A WeakRef's target (`weak.rs`).
    WeakTarget(std::rc::Weak<ObjData>),
    /// The parameter map of a mapped `arguments` object (see `ObjData::args_mapped`).
    ArgMap(Box<ArgMap>),
}

/// [[ParameterMap]]: `names[i]` is the parameter binding of `frame` that index `i` aliases, while it is mapped.
struct ArgMap {
    frame: Rc<Scope>,
    names: RefCell<Vec<Option<Rc<str>>>>,
}

/// A running closure: its definition, whether the call constructs, and the function object (for `caller`).
pub(crate) type CallFrame = (Rc<FuncDef>, bool, Option<Obj>);

type NativeFn = Rc<dyn Fn(&mut Interp, &Value, &[Value]) -> R<Value>>;

struct FuncDef {
    name: Option<Rc<str>>,
    params: Vec<a::Pat>,
    /// Read through `body()`; a lazy body is parsed by `Interp::ensure_body` before the first call.
    body: BodyCell,
    arrow: bool,
    is_async: bool,
    is_gen: bool,
    /// Named function expressions see their own name; methods do not.
    bind_self: bool,
    /// No `prototype` object: methods, accessors and async (non-generator) functions. Generators keep one.
    no_prototype: bool,
    uses_arguments: bool,
    uses_new_target: bool,
    /// The body (or an arrow inside it) reads `this`; other calls skip the binding.
    uses_this: bool,
    /// `(run_id, start, end)` of the function's text, for `Function.prototype.toString`.
    src: (u32, u32, u32),
    /// `var` names declared in the body (hoisted once, not rediscovered on every call).
    hoisted: Vec<Rc<str>>,
    /// Name of each plain-identifier parameter (`None` for patterns / rest), allocated once.
    param_names: Vec<Option<Rc<str>>>,
    /// Union of `name_bit` over `param_names`, so a call frame never re-hashes its parameters.
    param_mask: u64,
    strict: bool,
    class: Option<ClassInfo>,
    /// Lazy compilation state (`compile/mod.rs`); `Cold` until the function has been called enough.
    cstate: std::cell::RefCell<compile::CState>,
    /// Created while `Interp::no_compile_define` was set (a prelude that opted out): never analysed or compiled.
    no_compile: bool,
    /// Own properties the last instance built by `new` ended with (capped at 8): the next `this` reserves that many.
    ctor_props: Cell<u8>,
}

enum Body {
    Block(Rc<Vec<a::Stmt>>),
    Expr(Box<a::Expr>),
}

/// Where a builtin function's block body is in its run's source text, for a body that is not kept as an AST.
/// An idle start instantiates about 1800 prelude functions and calls about 5% of them, and the AST of a body is
/// about 16 times its text, so a body is parsed again from `Interp::sources` on its first call instead.
struct LazyBody {
    /// The run's source text (shared with `Interp::sources`; a closure may be called from another realm).
    text: Rc<str>,
    /// Position of the body's `{` and the position just past its `}` (1-based, as the spans of the run).
    lo: u32,
    hi: u32,
    /// The function kind the body is wrapped in to parse it again (`Wrap`).
    wrap: Wrap,
}

#[derive(Clone, Copy, PartialEq, Debug)]
enum Wrap {
    Function,
    Async,
    Generator,
    AsyncGenerator,
    Arrow,
    AsyncArrow,
}

impl Wrap {
    /// Text put before the body's `{`: the body then parses as the body of that kind of function.
    fn prefix(self) -> &'static str {
        match self {
            Wrap::Function => "(function()",
            Wrap::Async => "(async function()",
            Wrap::Generator => "(function*()",
            Wrap::AsyncGenerator => "(async function*()",
            Wrap::Arrow => "(()=>",
            Wrap::AsyncArrow => "(async()=>",
        }
    }
}

/// The body handed to `make_function`: the AST to keep, or the AST of the run to analyse (not to keep) with where
/// the body parses again from.
enum BodyIn<'a> {
    Eager(Body),
    Lazy(&'a [a::Stmt], LazyBody),
}

/// A function's body: the AST, or where to parse it from (`LazyBody`) until the first call.
struct BodyCell {
    ast: std::cell::OnceCell<Body>,
    /// Boxed: a definition is 8 bytes bigger for it, not 40.
    lazy: Option<Box<LazyBody>>,
}

impl BodyCell {
    fn eager(body: Body) -> BodyCell {
        BodyCell {
            ast: std::cell::OnceCell::from(body),
            lazy: None,
        }
    }
    fn lazy(lazy: LazyBody) -> BodyCell {
        BodyCell {
            ast: std::cell::OnceCell::new(),
            lazy: Some(Box::new(lazy)),
        }
    }
}

impl FuncDef {
    /// The body. `Interp::ensure_body` has run on every path that reaches a call.
    fn body(&self) -> &Body {
        self.body
            .ast
            .get()
            .expect("a lazy function body is parsed before the call")
    }
}

/// Non-local completion, doubling as the error type of evaluation.
pub enum Ctl {
    Throw(Value),
    Return(Value),
    Break(Option<Rc<str>>),
    Continue(Option<Rc<str>>),
    /// Construct outside the supported subset (feature name for the routing scan).
    Unsupported(String),
    /// `process.exit(code)`: unwinds everything.
    Exit(i32),
}

impl std::fmt::Debug for Ctl {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Ctl::Throw(_) => write!(f, "Throw(..)"),
            Ctl::Return(_) => write!(f, "Return(..)"),
            Ctl::Break(l) => write!(f, "Break({l:?})"),
            Ctl::Continue(l) => write!(f, "Continue({l:?})"),
            Ctl::Unsupported(x) => write!(f, "Unsupported({x})"),
            Ctl::Exit(c) => write!(f, "Exit({c})"),
        }
    }
}

pub type R<T> = Result<T, Ctl>;

/// Where an identifier resolves on a scope chain that holds a `with` record.
enum Resolved<'s> {
    /// The object of a `with` record whose `HasBinding` holds; `true` for a vm sandbox (`SK_VMGLOBAL`).
    Object(Obj, bool),
    /// A declarative scope that binds the name.
    Declared(&'s Scope),
}

#[derive(Clone)]
struct Binding {
    value: Value,
    mutable: bool,
    origin: Origin,
    /// Redefined as a data property by `Object.defineProperty` on `globalThis` (see `try_define`): a Node
    /// accessor global is an accessor only until then.
    redefined: bool,
}

/// How a global-scope binding relates to the `globalThis` object, for `delete`.
#[derive(Clone, Copy, PartialEq)]
enum Origin {
    /// builtins and host bindings: never removed by `delete`.
    Decl,
    /// top-level `var` or function of a script: non-configurable, `delete` returns false.
    Var,
    /// implicit global (assigned without a declaration): configurable, `delete` removes it.
    Prop,
    /// created by `Object.defineProperty(globalThis, ...)` with `configurable: true`: shown as a builtin
    /// (not enumerable), but `delete` removes it.
    Defined,
    /// top-level let/const/class: a scope binding only, not an own property of `globalThis`.
    Lexical,
    /// created by `Object.defineProperty(globalThis, ...)` with an explicit `(enumerable, configurable)`
    /// pair other than the `Defined` one.
    Attrs(bool, bool),
    /// the immutable self binding of a named function expression (a sloppy write is dropped, a strict one throws)
    SelfName,
}

/// Node 22's `globalThis` own properties, as `(name, e/w/c flags)` from the recorded surface (`-` where
/// the attribute is off; an accessor in Node is `e-c`/`--c`, shown here as its flags on a data property).
/// A binding named here takes these flags whatever its origin: a prelude's assignment is an implicit
/// global to thaw-js, but a non-enumerable builtin in Node.
const NODE_GLOBAL_FLAGS: &[(&str, &str)] = &[
    ("Object", "-wc"),
    ("Function", "-wc"),
    ("Array", "-wc"),
    ("Number", "-wc"),
    ("parseFloat", "-wc"),
    ("parseInt", "-wc"),
    ("Infinity", "---"),
    ("NaN", "---"),
    ("undefined", "---"),
    ("Boolean", "-wc"),
    ("String", "-wc"),
    ("Symbol", "-wc"),
    ("Date", "-wc"),
    ("Promise", "-wc"),
    ("RegExp", "-wc"),
    ("Error", "-wc"),
    ("AggregateError", "-wc"),
    ("EvalError", "-wc"),
    ("RangeError", "-wc"),
    ("ReferenceError", "-wc"),
    ("SyntaxError", "-wc"),
    ("TypeError", "-wc"),
    ("URIError", "-wc"),
    ("globalThis", "-wc"),
    ("JSON", "-wc"),
    ("Math", "-wc"),
    ("Intl", "-wc"),
    ("ArrayBuffer", "-wc"),
    ("Atomics", "-wc"),
    ("Uint8Array", "-wc"),
    ("Int8Array", "-wc"),
    ("Uint16Array", "-wc"),
    ("Int16Array", "-wc"),
    ("Uint32Array", "-wc"),
    ("Int32Array", "-wc"),
    ("Float16Array", "-wc"),
    ("Float32Array", "-wc"),
    ("Float64Array", "-wc"),
    ("Uint8ClampedArray", "-wc"),
    ("BigUint64Array", "-wc"),
    ("BigInt64Array", "-wc"),
    ("DataView", "-wc"),
    ("Map", "-wc"),
    ("BigInt", "-wc"),
    ("Set", "-wc"),
    ("WeakMap", "-wc"),
    ("WeakSet", "-wc"),
    ("Proxy", "-wc"),
    ("Reflect", "-wc"),
    ("FinalizationRegistry", "-wc"),
    ("WeakRef", "-wc"),
    ("decodeURI", "-wc"),
    ("decodeURIComponent", "-wc"),
    ("encodeURI", "-wc"),
    ("encodeURIComponent", "-wc"),
    ("escape", "-wc"),
    ("unescape", "-wc"),
    ("eval", "-wc"),
    ("isFinite", "-wc"),
    ("isNaN", "-wc"),
    ("console", "-wc"),
    ("process", "--c"),
    ("global", "ewc"),
    ("Buffer", "--c"),
    ("clearImmediate", "ewc"),
    ("setImmediate", "ewc"),
    ("URL", "-wc"),
    ("URLSearchParams", "-wc"),
    ("DOMException", "-wc"),
    ("AbortController", "-wc"),
    ("AbortSignal", "-wc"),
    ("Event", "-wc"),
    ("EventTarget", "-wc"),
    ("TextEncoder", "-wc"),
    ("TextDecoder", "-wc"),
    ("TransformStream", "-wc"),
    ("TransformStreamDefaultController", "-wc"),
    ("WritableStream", "-wc"),
    ("WritableStreamDefaultController", "-wc"),
    ("WritableStreamDefaultWriter", "-wc"),
    ("ReadableStream", "-wc"),
    ("ReadableStreamDefaultReader", "-wc"),
    ("ReadableStreamBYOBReader", "-wc"),
    ("ReadableStreamBYOBRequest", "-wc"),
    ("ReadableByteStreamController", "-wc"),
    ("ReadableStreamDefaultController", "-wc"),
    ("ByteLengthQueuingStrategy", "-wc"),
    ("CountQueuingStrategy", "-wc"),
    ("TextEncoderStream", "-wc"),
    ("TextDecoderStream", "-wc"),
    ("CompressionStream", "-wc"),
    ("DecompressionStream", "-wc"),
    ("clearInterval", "ewc"),
    ("clearTimeout", "ewc"),
    ("setInterval", "ewc"),
    ("setTimeout", "ewc"),
    ("queueMicrotask", "ewc"),
    ("structuredClone", "ewc"),
    ("atob", "ewc"),
    ("btoa", "ewc"),
    ("BroadcastChannel", "-wc"),
    ("MessageChannel", "-wc"),
    ("MessagePort", "-wc"),
    ("Blob", "-wc"),
    ("File", "-wc"),
    ("Performance", "-wc"),
    ("PerformanceEntry", "-wc"),
    ("PerformanceMark", "-wc"),
    ("PerformanceMeasure", "-wc"),
    ("PerformanceObserver", "-wc"),
    ("PerformanceObserverEntryList", "-wc"),
    ("PerformanceResourceTiming", "-wc"),
    ("performance", "e-c"),
    ("fetch", "ewc"),
    ("FormData", "-wc"),
    ("Headers", "-wc"),
    ("Request", "-wc"),
    ("Response", "-wc"),
    ("MessageEvent", "-wc"),
    ("WebSocket", "-wc"),
    ("Iterator", "-wc"),
    ("SharedArrayBuffer", "-wc"),
    ("WebAssembly", "-wc"),
    ("Navigator", "-wc"),
    ("navigator", "e-c"),
    ("crypto", "e-c"),
    ("Crypto", "-wc"),
    ("CryptoKey", "-wc"),
    ("SubtleCrypto", "-wc"),
    ("CustomEvent", "-wc"),
];

/// A Node 22 accessor global: `globalThis` shows it as an accessor property, not data, until
/// `Object.defineProperty` redefines it as data. The scope binding keeps the value, so a free identifier
/// reads it directly and the compiled paths are unchanged. `set` names the setter (None: getter only);
/// `checks_receiver` makes the getter throw for a receiver that is neither nullish nor the global object,
/// as V8's `crypto` getter does. Getter and setter lengths are 0 and 1.
struct NodeAccessorGlobal {
    name: &'static str,
    get: &'static str,
    set: Option<&'static str>,
    checks_receiver: bool,
}

const NODE_ACCESSOR_GLOBALS: &[NodeAccessorGlobal] = &[
    NodeAccessorGlobal {
        name: "process",
        get: "get",
        set: Some("set"),
        checks_receiver: false,
    },
    NodeAccessorGlobal {
        name: "Buffer",
        get: "get",
        set: Some("set"),
        checks_receiver: false,
    },
    NodeAccessorGlobal {
        name: "performance",
        get: "get performance",
        set: Some("set performance"),
        checks_receiver: false,
    },
    NodeAccessorGlobal {
        name: "navigator",
        get: "get navigator",
        set: None,
        checks_receiver: false,
    },
    NodeAccessorGlobal {
        name: "crypto",
        get: "get crypto",
        set: None,
        checks_receiver: true,
    },
];

/// The `NODE_ACCESSOR_GLOBALS` entry of binding `name`, when the binding is still in accessor form (a
/// lexical binding, or one redefined as data, is not).
fn node_accessor(name: &str, b: &Binding) -> Option<&'static NodeAccessorGlobal> {
    if b.origin == Origin::Lexical || b.redefined {
        return None;
    }
    NODE_ACCESSOR_GLOBALS.iter().find(|a| a.name == name)
}

/// A global binding as an own property of `globalThis`: its slot (data, or the accessor pair of a
/// `NODE_ACCESSOR_GLOBALS` name) and Node's attributes.
pub(crate) struct GlobalProp {
    pub slot: Slot,
    pub enumerable: bool,
    pub writable: bool,
    pub configurable: bool,
}

/// `(enumerable, writable, configurable)` of global binding `name` as `globalThis` shows it, or None
/// when it is not an own property: lexical bindings, and `__thaw_*` internals, which scope lookup and
/// property reads still resolve. A name in `NODE_GLOBAL_FLAGS` takes Node's flags (its writable bit is
/// the binding's mutability once it was redefined); the rest follow the binding's origin.
/// The binding `globalThis` shows for `name`: a lexical global hides nothing of the object record it shadowed.
fn global_view<'a>(vars: &'a Vars, name: &str, b: &'a Binding) -> &'a Binding {
    if b.origin == Origin::Lexical {
        if let Some(s) = vars.shadowed(name) {
            return s;
        }
    }
    b
}

fn global_view_flags(name: &str, b: &Binding) -> Option<(bool, bool, bool)> {
    if hidden_global_name(name) || b.origin == Origin::Lexical {
        return None;
    }
    if let Some((_, f)) = NODE_GLOBAL_FLAGS.iter().find(|(n, _)| *n == name) {
        let f = f.as_bytes();
        let writable = if b.redefined { b.mutable } else { f[1] == b'w' };
        return Some((f[0] == b'e', writable, f[2] == b'c'));
    }
    match b.origin {
        Origin::Lexical | Origin::SelfName => None,
        Origin::Decl | Origin::Defined => Some((false, b.mutable, true)),
        Origin::Var => Some((true, b.mutable, false)),
        Origin::Prop => Some((true, b.mutable, true)),
        Origin::Attrs(e, c) => Some((e, b.mutable, c)),
    }
}

/// `__thaw_*` names are thaw-js internals: scope lookup and property reads still resolve them, but the
/// `globalThis` object view (`in`, keys, own names, descriptors) never shows them.
pub(crate) fn hidden_global_name(name: &str) -> bool {
    name.starts_with("__thaw_") || name.starts_with(SHADOW_PREFIX)
}

/// A resolved assignment / update / read-modify-write target.
enum Loc<'a> {
    Ident(&'a a::Ident),
    /// An identifier resolved up front (a `with` record or an eval-visible scope): the write goes to it
    /// even when a nearer binding appears or the property vanishes meanwhile.
    Ref(&'a a::Ident, IdRef),
    Prop(Value, Key<'a>),
    /// `obj[i]` with a non-negative integer `i`.
    Index(Value, usize),
    /// `obj[k]` whose key is an object still awaiting ToPropertyKey (it runs at GetValue/PutValue).
    Raw(Value, Value),
    /// `super[key]`: the super base, the `this` receiver and the converted key.
    Super(Value, Value, Rc<str>),
    /// `super[k]` with `k` awaiting ToPropertyKey.
    RawSuper(Value, Value, Value),
}

/// The binding an identifier reference resolved to (ResolveBinding), kept for the later Get/Put.
enum IdRef {
    /// A `with` object whose `HasBinding` held.
    Obj(Obj),
    /// A declarative scope that binds the name.
    Decl(Rc<Scope>),
    Unresolved,
    /// A strict-mode assignment target found unresolvable before its right-hand side ran: PutValue throws.
    Unresolvable,
}

/// A property key: borrowed from the syntax tree for `obj.name`, owned when computed.
pub(crate) enum Key<'a> {
    Borrowed(&'a str),
    Owned(Rc<str>),
}

impl std::ops::Deref for Key<'_> {
    type Target = str;
    fn deref(&self) -> &str {
        match self {
            Key::Borrowed(s) => s,
            Key::Owned(r) => r,
        }
    }
}

/// FxHash: the identifier keys are short and not attacker-chosen, SipHash is pure overhead here.
#[derive(Default, Clone, Copy)]
pub(crate) struct FxHasher(u64);

impl std::hash::Hasher for FxHasher {
    fn write(&mut self, bytes: &[u8]) {
        const K: u64 = 0x517c_c1b7_2722_0a95;
        let (chunks, remainder) = bytes.as_chunks::<8>();
        for c in chunks {
            let w = u64::from_le_bytes(*c);
            self.0 = (self.0.rotate_left(5) ^ w).wrapping_mul(K);
        }
        for &b in remainder {
            self.0 = (self.0.rotate_left(5) ^ b as u64).wrapping_mul(K);
        }
    }
    fn finish(&self) -> u64 {
        // Rotate so the high (well-mixed) bits reach the low bits hashbrown uses for buckets;
        // f64 bits of small integers have zero low words, which otherwise collide.
        self.0.rotate_left(26)
    }
}

pub(crate) type FxMap<K, V> = HashMap<K, V, std::hash::BuildHasherDefault<FxHasher>>;

/// The variables of one scope: a short list searched linearly, indexed once it grows.
#[derive(Default)]
struct Vars {
    list: Vec<(Rc<str>, Binding)>,
    index: Option<FxMap<Rc<str>, usize>>,
}

const SHADOW_PREFIX: &str = "@@shadow:";

/// Scopes with at least this many variables get a hash index.
const VARS_INDEX_MIN: usize = 16;

impl Vars {
    /// Global scope only: the builtin / var binding a top-level `let`/`const`/`class` of the same name replaced,
    /// kept under a hidden `@@shadow:` key. `globalThis` keeps showing it (the declarative record shadows the
    /// object record, it does not overwrite it).
    fn shadowed(&self, name: &str) -> Option<&Binding> {
        self.get(&format!("{SHADOW_PREFIX}{name}"))
    }
    fn position(&self, key: &str) -> Option<usize> {
        match &self.index {
            Some(map) => map.get(key).copied(),
            // a name interned for this key matches by pointer; any other name compares by string
            None => self.list.iter().position(|(name, _)| {
                (name.as_ptr() == key.as_ptr() && name.len() == key.len()) || &**name == key
            }),
        }
    }
    fn get(&self, key: &str) -> Option<&Binding> {
        self.position(key).map(|i| &self.list[i].1)
    }
    fn get_mut(&mut self, key: &str) -> Option<&mut Binding> {
        let i = self.position(key)?;
        Some(&mut self.list[i].1)
    }
    fn contains_key(&self, key: &str) -> bool {
        self.position(key).is_some()
    }
    fn insert(&mut self, key: Rc<str>, binding: Binding) {
        if let Some(i) = self.position(&key) {
            self.list[i].1 = binding;
            return;
        }
        self.push_new(key, binding);
    }
    fn remove(&mut self, key: &str) {
        let Some(i) = self.position(key) else { return };
        self.list.remove(i);
        if self.index.is_some() {
            self.index = Some(
                self.list
                    .iter()
                    .enumerate()
                    .map(|(i, (k, _))| (k.clone(), i))
                    .collect(),
            );
        }
    }
    /// Append a key known to be absent.
    fn push_new(&mut self, key: Rc<str>, binding: Binding) {
        let i = self.list.len();
        if let Some(map) = &mut self.index {
            map.insert(key.clone(), i);
        }
        self.list.push((key, binding));
        if self.index.is_none() && self.list.len() >= VARS_INDEX_MIN {
            self.index = Some(
                self.list
                    .iter()
                    .enumerate()
                    .map(|(i, (name, _))| (name.clone(), i))
                    .collect(),
            );
        }
    }
    fn keys(&self) -> impl Iterator<Item = &Rc<str>> {
        self.list.iter().map(|(name, _)| name)
    }
    fn values(&self) -> impl Iterator<Item = &Binding> {
        self.list.iter().map(|(_, binding)| binding)
    }
    fn iter(&self) -> impl Iterator<Item = (&Rc<str>, &Binding)> {
        self.list.iter().map(|(name, binding)| (name, binding))
    }
}

/// One bit of a scope's name filter: a lookup skips every scope whose filter lacks the name's bit.
/// Every byte feeds an Fx-style fold and the top 6 bits pick the bit, so names that differ only in
/// their middle still spread out. Collisions just cost a walk.
fn name_bit(name: &str) -> u64 {
    let mut h: u64 = 0;
    for &b in name.as_bytes() {
        h = (h.rotate_left(5) ^ u64::from(b)).wrapping_mul(0x517c_c1b7_2722_0a95);
    }
    1u64 << (h >> 58)
}

/// One scope walk to the binding of `name` that runs `f` on it in place. `None` (with nothing
/// changed) when `f` declines, when a `with` record comes first, or when no scope binds the name;
/// callers then take the generic path.
fn with_binding_mut<T>(
    scope: &Rc<Scope>,
    name: &str,
    f: impl FnOnce(&mut Binding) -> Option<T>,
) -> Option<T> {
    let bit = name_bit(name);
    let mut cur: &Scope = scope;
    loop {
        if cur.mask.get() & bit != 0 {
            if cur.with.is_some() {
                return None;
            }
            if let Some(b) = cur.vars.borrow_mut().get_mut(name) {
                return f(b);
            }
        }
        cur = cur.parent.as_deref()?;
    }
}

/// `name += rhs` for a string binding, appended in place. `cur` is the caller's snapshot of the
/// binding, taken before the right-hand side ran. It is released only after the binding is known
/// to still hold that same string, so a binding that is the sole owner can grow without a copy.
/// Returns `None` with `cur` untouched when the generic path must run (const, `with`, missing
/// binding, or the right-hand side reassigned the binding).
fn append_in_place(scope: &Rc<Scope>, name: &str, cur: &mut Value, rhs: &JsStr) -> Option<Value> {
    with_binding_mut(scope, name, |b| {
        if !b.mutable {
            return None;
        }
        let (Value::Str(js), Value::Str(snap)) = (&mut b.value, &*cur) else {
            return None;
        };
        if !JsStr::ptr_eq(js, snap) {
            return None;
        }
        *cur = Value::Undefined;
        js.push_joined(rhs);
        Some(b.value.clone())
    })
}

/// A Symbol value (a Symbol object here, see `reject_symbol_operand`).
fn is_symbol_object(v: &Value) -> bool {
    matches!(v, Value::Object(o) if matches!(&*o.kind.borrow(), Kind::Symbol { .. }))
}

/// The first proxy on `o`'s prototype chain when no object before it owns `key` (and `o` does not).
fn proxy_before_holder(o: &Obj, key: &str) -> Option<Obj> {
    let mut cur = o.proto.borrow().clone();
    let mut any = false;
    while let Some(c) = cur.clone() {
        if matches!(&*c.kind.borrow(), Kind::Proxy(_)) {
            any = true;
            break;
        }
        cur = c.proto.borrow().clone();
    }
    if !any || find_own(o, key).is_some() {
        return None;
    }
    let mut cur = o.proto.borrow().clone();
    while let Some(c) = cur {
        if matches!(&*c.kind.borrow(), Kind::Proxy(_)) {
            return Some(c);
        }
        if find_own(&c, key).is_some() {
            return None;
        }
        cur = c.proto.borrow().clone();
    }
    None
}

/// Arithmetic and relational operators on two numbers, without `binary()`'s coercion chain.
fn number_binop(op: a::BinaryOp, x: f64, y: f64) -> Option<Value> {
    use a::BinaryOp as B;
    Some(match op {
        B::Add => Value::Number(x + y),
        B::Sub => Value::Number(x - y),
        B::Mul => Value::Number(x * y),
        B::Div => Value::Number(x / y),
        B::Mod => Value::Number(js_rem(x, y)),
        B::Lt => Value::Bool(x < y),
        B::LtEq => Value::Bool(x <= y),
        B::Gt => Value::Bool(x > y),
        B::GtEq => Value::Bool(x >= y),
        B::BitAnd => Value::Number((to_int32(x) & to_int32(y)) as f64),
        B::BitOr => Value::Number((to_int32(x) | to_int32(y)) as f64),
        B::BitXor => Value::Number((to_int32(x) ^ to_int32(y)) as f64),
        B::LShift => Value::Number(to_int32(x).wrapping_shl(to_int32(y) as u32 & 31) as f64),
        B::RShift => Value::Number((to_int32(x) >> (to_int32(y) as u32 & 31)) as f64),
        B::ZeroFillRShift => {
            Value::Number(((to_int32(x) as u32) >> (to_int32(y) as u32 & 31)) as f64)
        }
        _ => return None,
    })
}

/// The binary operator behind a compound assignment (`None` for `=`, `&&=`, `||=`, `??=`).
fn compound_binop(op: a::AssignOp) -> Option<a::BinaryOp> {
    use a::AssignOp as A;
    use a::BinaryOp as B;
    Some(match op {
        A::AddAssign => B::Add,
        A::SubAssign => B::Sub,
        A::MulAssign => B::Mul,
        A::DivAssign => B::Div,
        A::ModAssign => B::Mod,
        A::ExpAssign => B::Exp,
        A::LShiftAssign => B::LShift,
        A::RShiftAssign => B::RShift,
        A::ZeroFillRShiftAssign => B::ZeroFillRShift,
        A::BitOrAssign => B::BitOr,
        A::BitXorAssign => B::BitXor,
        A::BitAndAssign => B::BitAnd,
        _ => return None,
    })
}

impl Drop for Scope {
    fn drop(&mut self) {
        crate::mem_trace::scope_dropped();
        gc_registry::unregister_scope(self);
    }
}

pub struct Scope {
    vars: RefCell<Vars>,
    /// Union of `name_bit` over the declared names (no false negatives).
    mask: Cell<u64>,
    parent: Option<Rc<Scope>>,
    strict: Cell<bool>,
    /// Object environment record of a `with` statement (its `mask` matches every name).
    with: Option<Obj>,
    /// Some scope on the chain (self included) is a `with` record.
    in_with: bool,
    /// The `this` bound by a non-arrow call frame, the global scope, or a class scope.
    this_val: RefCell<Option<Value>>,
    /// `SK_*` bits: what kind of frame this scope is, for direct eval.
    kind: Cell<u8>,
    /// Index in the `gc_registry` scope list, or `gc_registry::NONE` (set only once a closure captures it).
    reg_idx: Cell<u32>,
}

/// A scope that receives the `var`s and functions of sloppy direct eval code: a call frame, the global
/// scope, or a strict eval's own scope.
const SK_VAR: u8 = 1;
/// A non-arrow call frame (`new.target` is bound in it).
const SK_FUNC: u8 = 2;
/// A class field initializer frame (`this` is bound, `arguments` is not).
const SK_FIELD: u8 = 4;
/// The `with` scope of a vm context's sandbox (vm.rs): the global object's record, not a user `with`, so a call it
/// resolves has no `this` object.
const SK_VMGLOBAL: u8 = 8;
/// A call frame whose parameter expressions are being evaluated: a direct eval there sees the
/// parameter environment (`arguments` and the parameters are bound outside the body's var scope).
const SK_PARAMS: u8 = 16;

impl Scope {
    fn new(parent: Option<Rc<Scope>>) -> Rc<Scope> {
        let strict = parent.as_ref().is_some_and(|p| p.strict.get());
        let in_with = parent.as_ref().is_some_and(|p| p.in_with);
        crate::mem_trace::scope_created();
        Rc::new(Scope {
            vars: RefCell::new(Vars::default()),
            mask: Cell::new(0),
            parent,
            strict: Cell::new(strict),
            with: None,
            in_with,
            this_val: RefCell::new(None),
            kind: Cell::new(0),
            reg_idx: Cell::new(gc_registry::NONE),
        })
    }
    fn new_with(parent: Rc<Scope>, obj: Obj) -> Rc<Scope> {
        crate::mem_trace::scope_created();
        Rc::new(Scope {
            vars: RefCell::new(Vars::default()),
            mask: Cell::new(u64::MAX),
            strict: Cell::new(parent.strict.get()),
            parent: Some(parent),
            with: Some(obj),
            in_with: true,
            this_val: RefCell::new(None),
            kind: Cell::new(0),
            reg_idx: Cell::new(gc_registry::NONE),
        })
    }
    /// A builtin or host binding: an own property of `globalThis` when it is global.
    fn declare(&self, name: &str, value: Value, mutable: bool) {
        self.declare_with(name.into(), value, mutable, Origin::Decl);
    }
    fn set_this(&self, value: Value) {
        *self.this_val.borrow_mut() = Some(value);
    }
    /// Replaces the `this` of the nearest scope that has one (`super()` returned another object).
    fn rebind_this(&self, value: Value) {
        let mut cur: &Scope = self;
        loop {
            if cur.this_val.borrow().is_some() {
                *cur.this_val.borrow_mut() = Some(value);
                return;
            }
            match cur.parent.as_deref() {
                Some(p) => cur = p,
                None => return,
            }
        }
    }
    /// A lexical binding (let/const/class and the block-level function forms).
    fn declare_rc(&self, name: Rc<str>, value: Value, mutable: bool) {
        self.declare_with(name, value, mutable, Origin::Lexical);
    }
    fn declare_with(&self, name: Rc<str>, value: Value, mutable: bool, origin: Origin) {
        let bit = name_bit(&name);
        let maybe_present = self.mask.get() & bit != 0;
        self.mask.set(self.mask.get() | bit);
        let binding = Binding {
            value,
            mutable,
            origin,
            redefined: false,
        };
        let mut vars = self.vars.borrow_mut();
        if maybe_present {
            if origin == Origin::Lexical && self.parent.is_none() {
                if let Some(old) = vars
                    .get(&name)
                    .filter(|b| b.origin != Origin::Lexical)
                    .cloned()
                {
                    vars.insert(format!("{SHADOW_PREFIX}{name}").into(), old);
                }
            }
            vars.insert(name, binding);
        } else {
            vars.push_new(name, binding);
        }
    }
    /// Declare `name` as `undefined` unless this scope already has it (a hoisted `var`).
    fn declare_if_absent(&self, name: &Rc<str>) {
        let bit = name_bit(name);
        if self.mask.get() & bit != 0 && self.vars.borrow().contains_key(name) {
            // a `var` of the function expression's own name is a fresh binding that shadows the self binding
            if let Some(b) = self.vars.borrow_mut().get_mut(name) {
                if b.origin == Origin::SelfName {
                    *b = Binding {
                        value: Value::Undefined,
                        mutable: true,
                        origin: Origin::Decl,
                        redefined: false,
                    };
                }
            }
            return;
        }
        self.mask.set(self.mask.get() | bit);
        self.vars.borrow_mut().push_new(
            name.clone(),
            Binding {
                value: Value::Undefined,
                mutable: true,
                origin: Origin::Decl,
                redefined: false,
            },
        );
    }
    /// A hoisted global `var` with `origin`: `undefined` unless the global already has `name`
    /// (an existing global keeps its origin).
    fn declare_global_var(&self, name: &Rc<str>, origin: Origin) {
        if self.vars.borrow().contains_key(name) {
            return;
        }
        self.declare_if_absent(name);
        self.set_origin(name, origin);
    }
    fn set_origin(&self, name: &str, origin: Origin) {
        if let Some(b) = self.vars.borrow_mut().get_mut(name) {
            b.origin = origin;
        }
    }
    fn set_redefined(&self, name: &str) {
        if let Some(b) = self.vars.borrow_mut().get_mut(name) {
            b.redefined = true;
        }
    }
    fn clear_redefined(&self) {
        for (_, b) in self.vars.borrow_mut().list.iter_mut() {
            b.redefined = false;
        }
    }
    fn copy_of(&self, parent: Rc<Scope>) -> Rc<Scope> {
        let mut vars = Vars::default();
        for (k, b) in self.vars.borrow().iter() {
            vars.insert(
                k.clone(),
                Binding {
                    value: b.value.clone(),
                    mutable: b.mutable,
                    origin: b.origin,
                    redefined: b.redefined,
                },
            );
        }
        crate::mem_trace::scope_created();
        Rc::new(Scope {
            vars: RefCell::new(vars),
            mask: Cell::new(self.mask.get()),
            in_with: self.in_with || parent.in_with,
            parent: Some(parent),
            strict: Cell::new(self.strict.get()),
            with: self.with.clone(),
            this_val: RefCell::new(self.this_val.borrow().clone()),
            kind: Cell::new(self.kind.get()),
            reg_idx: Cell::new(gc_registry::NONE),
        })
    }
}

/// One parsed `'static` prelude: its run id, statements and text, shared by every vm realm on the thread.
struct SharedRun {
    run_id: u32,
    stmts: Rc<Vec<a::Stmt>>,
    source: Rc<str>,
    /// `bit` of each hint slot annotation pushed, in order (the slots themselves are per realm).
    hint_bits: Vec<u64>,
}

// Preludes already parsed and annotated on this thread (`run_shared`), keyed by text and hint base.
thread_local! {
    static SHARED_PRELUDES: RefCell<FxMap<(usize, usize, usize), Rc<SharedRun>>> = RefCell::new(FxMap::default());
}

#[cfg(test)]
thread_local! {
    pub(crate) static PRELUDE_PARSES: Cell<usize> = const { Cell::new(0) };
}

#[cfg(test)]
pub(crate) fn shared_prelude_entries() -> usize {
    SHARED_PRELUDES.with(|c| c.borrow().len())
}

/// Process-wide run counter: every realm draws from it, so `(run_id, span)` cache keys never collide.
static RUN_IDS: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);

pub(crate) fn next_run_id() -> u32 {
    RUN_IDS.fetch_add(1, std::sync::atomic::Ordering::Relaxed) + 1
}

/// The statements of a script; an ES module declaration is unsupported.
fn module_stmts(module: a::Module) -> R<Vec<a::Stmt>> {
    let mut stmts = Vec::new();
    for item in module.body {
        match item {
            a::ModuleItem::Stmt(s) => stmts.push(s),
            a::ModuleItem::ModuleDecl(_) => return unsupported("esm-syntax"),
        }
    }
    Ok(stmts)
}

/// Realm ids are process-wide (worker threads share the platform tables), starting at 1.
static REALM_IDS: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(1);

fn next_realm_id() -> usize {
    REALM_IDS.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
}

fn unsupported<T>(what: &str) -> R<T> {
    Err(Ctl::Unsupported(what.to_string()))
}

impl Value {
    pub fn str(s: &str) -> Value {
        Value::Str(s.into())
    }
    fn truthy(&self) -> bool {
        match self {
            Value::Undefined | Value::Hole | Value::Null => false,
            Value::Bool(b) => *b,
            Value::Number(n) => !(*n == 0.0 || n.is_nan()),
            Value::Str(s) => !s.is_empty(),
            Value::BigInt(b) => !num_traits::Zero::is_zero(&**b),
            Value::Object(_) => true,
        }
    }
    pub fn as_number(&self) -> Option<f64> {
        if let Value::Number(n) = self {
            Some(*n)
        } else {
            None
        }
    }
    /// Whether `new` accepts this value: the same test `construct_with` applies.
    pub(crate) fn is_constructor(&self) -> bool {
        let Value::Object(o) = self else {
            return false;
        };
        if o.no_ctor.get() {
            return false;
        }
        let native = match &*o.kind.borrow() {
            Kind::Closure { def, .. } => {
                return !def.arrow && !def.is_async && !def.is_gen && !def.no_prototype
            }
            Kind::Native(_) => true,
            Kind::Proxy(p) => return p.callable && p.target.is_constructor(),
            _ => return false,
        };
        native && native_is_constructor(o)
    }

    fn is_callable(&self) -> bool {
        matches!(self, Value::Object(o) if match &*o.kind.borrow() {
            Kind::Closure { .. } | Kind::Native(_) => true,
            Kind::Proxy(p) => p.callable,
            _ => false,
        })
    }
}

/// Whether a native function has a [[Construct]]: the constructors carry an own `prototype` (Proxy and bound
/// functions are marked `@@ctor`, a host callback `@@hostcb`); every other native (a method, a getter, a
/// resolving function, `eval`) is not a constructor.
fn native_is_constructor(o: &Obj) -> bool {
    ["prototype", "@@ctor", "@@hostcb"]
        .iter()
        .any(|k| find_own(o, k).is_some())
}

fn new_obj(proto: Option<Obj>, kind: Kind) -> Obj {
    let closure_counted = matches!(kind, Kind::Closure { .. });
    crate::mem_trace::obj_created(closure_counted);
    let obj = Rc::new(ObjData {
        raw_props: PropVec::new(),
        lazy_proto: Cell::new(false),
        native_text: Cell::new(false),
        raw_this: Cell::new(false),
        error_proto: Cell::new(0),
        error_instance: Cell::new(false),
        arguments_obj: Cell::new(false),
        args_mapped: Cell::new(false),
        proto: RefCell::new(proto),
        kind: RefCell::new(kind),
        frozen: Cell::new(false),
        len_ro: Cell::new(false),
        ext: Cell::new(0),
        sparse: OnceCell::new(),
        weak: OnceCell::new(),
        charged: Cell::new(0),
        realm_tag: Cell::new(0),
        closure_counted,
        reg_idx: Cell::new(gc_registry::NONE),
        watched: Cell::new(false),
        fn_gone: Cell::new(0),
        no_ctor: Cell::new(false),
    });
    gc_registry::register_obj(&obj);
    account(&obj);
    obj
}

pub(crate) fn number_to_string(n: f64) -> String {
    if n.is_nan() {
        "NaN".into()
    } else if n.is_infinite() {
        if n > 0.0 {
            "Infinity".into()
        } else {
            "-Infinity".into()
        }
    } else if n == 0.0 {
        "0".into()
    } else if n.abs() >= 1e21 || n.abs() < 1e-6 {
        // JS switches to exponent form outside [1e-6, 1e21); Rust's `{:e}` has the shortest digits.
        let s = format!("{n:e}");
        match s.split_once('e') {
            Some((m, e)) if !e.starts_with('-') => format!("{m}e+{e}"),
            _ => s,
        }
    } else if n.fract() == 0.0 && n.abs() < 9007199254740992.0 {
        (n as i64).to_string()
    } else if n.fract() == 0.0 {
        // large integers: the shortest round-trip digits, zero padded (not the exact binary value)
        let s = format!("{:e}", n.abs());
        let (m, e) = s.split_once('e').unwrap_or((&s, "0"));
        let digits: String = m.chars().filter(|c| *c != '.').collect();
        let exp: usize = e.parse().unwrap_or(0);
        let pad = (exp + 1).saturating_sub(digits.len());
        format!(
            "{}{digits}{}",
            if n < 0.0 { "-" } else { "" },
            "0".repeat(pad)
        )
    } else {
        format!("{n}")
    }
}

/// ECMAScript WhiteSpace and LineTerminator (not Unicode `White_Space`: U+FEFF is in, U+0085 is out).
fn is_js_space(c: char) -> bool {
    matches!(
        c,
        '\t' | '\n' | '\u{b}' | '\u{c}' | '\r' | ' ' | '\u{a0}' | '\u{1680}' | '\u{2000}'
            ..='\u{200a}'
                | '\u{2028}'
                | '\u{2029}'
                | '\u{202f}'
                | '\u{205f}'
                | '\u{3000}'
                | '\u{feff}'
    )
}

pub(crate) fn string_to_number(s: &str) -> f64 {
    let t = s.trim_matches(is_js_space);
    if t.is_empty() {
        return 0.0;
    }
    if let Some(hex) = t.strip_prefix("0x").or_else(|| t.strip_prefix("0X")) {
        return i64::from_str_radix(hex, 16).map_or(f64::NAN, |v| v as f64);
    }
    for (p, radix) in [("0b", 2), ("0B", 2), ("0o", 8), ("0O", 8)] {
        if let Some(digits) = t.strip_prefix(p) {
            return if !digits.is_empty() && digits.chars().all(|c| c.is_digit(radix)) {
                digits.chars().fold(0.0, |a, c| {
                    a * radix as f64 + c.to_digit(radix).unwrap() as f64
                })
            } else {
                f64::NAN
            };
        }
    }
    match t {
        "Infinity" | "+Infinity" => f64::INFINITY,
        "-Infinity" => f64::NEG_INFINITY,
        _ if t.chars().any(|c| c.is_alphabetic() && c != 'e' && c != 'E') => f64::NAN,
        _ => t.parse().unwrap_or(f64::NAN),
    }
}

/// Number::remainder (`x % y`). Integral operands below 2^53 take an integer remainder (exact, and much cheaper than
/// libm `fmod`); a zero result keeps the sign of `x` (`-4 % 2` is `-0`). Everything else is `fmod`.
#[inline]
pub(crate) fn js_rem(x: f64, y: f64) -> f64 {
    const LIM: f64 = 9007199254740992.0;
    let (xi, yi) = (x as i64, y as i64);
    if xi as f64 == x && yi as f64 == y && yi != 0 && x.abs() < LIM && y.abs() < LIM {
        let r = (xi % yi) as f64;
        return if r == 0.0 { 0.0f64.copysign(x) } else { r };
    }
    x % y
}

pub(crate) fn to_int32(n: f64) -> i32 {
    // |n| < 2^63: `as i64` truncates toward zero (no libm `trunc` call) and `as i32` keeps the
    // low 32 bits, which is ToInt32. NaN fails this comparison too, so it reaches the check below.
    if n.abs() < 9.2e18 {
        return n as i64 as i32;
    }
    if !n.is_finite() {
        return 0;
    }
    (n.trunc().rem_euclid(4294967296.0) as u64 as u32) as i32
}

pub(crate) fn strict_equals(x: &Value, y: &Value) -> bool {
    match (x, y) {
        (Value::Undefined, Value::Undefined) | (Value::Null, Value::Null) => true,
        (Value::Bool(p), Value::Bool(q)) => p == q,
        (Value::Number(p), Value::Number(q)) => p == q,
        (Value::Str(p), Value::Str(q)) => p == q,
        (Value::BigInt(p), Value::BigInt(q)) => p == q,
        (Value::Object(p), Value::Object(q)) => Rc::ptr_eq(p, q),
        _ => false,
    }
}

/// A cached native Error: `(name, message, thaw-js Error, identity of the native allocation)`. The
/// identity tells the Error apart from a later one allocated at the same address.
pub(crate) type NativeError = (String, String, Value, Option<thaw_arena::AllocationId>);

pub struct Interp {
    global: Rc<Scope>,
    object_proto: Obj,
    function_proto: Obj,
    array_proto: Obj,
    string_proto: Obj,
    /// `(property count, any array-index key)` of `Object.prototype`, refreshed when the count changes
    op_index_cache: std::cell::Cell<(usize, bool)>,
    regexp_proto: Obj,
    number_proto: Obj,
    bool_proto: Obj,
    global_object: Obj,
    /// The accessor pair of each `NODE_ACCESSOR_GLOBALS` name, built once (`node_accessor_slots`).
    global_accessors: Vec<(&'static str, Slot)>,
    regex_cache: HashMap<(String, String), Rc<regress::Regex>>,
    /// The realm's last successful match (legacy `RegExp.$1`-style statics).
    last_match: regexp_statics::LastMatch,
    fn_cache: FxMap<(u32, u32), Rc<FuncDef>>,
    tpl_cache: FxMap<(u32, u32), Value>,
    /// Script text by `run_id` (function source for `toString`).
    pub(crate) sources: FxMap<u32, Rc<str>>,
    /// For statements (by position) whose body creates closures, so each iteration needs its own bindings.
    loop_captures: FxMap<(u32, u32), bool>,
    /// By assignment position: the right-hand side holds a direct `eval`.
    eval_rhs: FxMap<(u32, u32), bool>,
    /// By function position: an object-literal method whose body reaches `super`.
    pub(crate) uses_super: FxMap<(u32, u32), bool>,
    /// By the position of a statement list's first `let`/`const`/class: the names to put in their TDZ.
    tdz_names: FxMap<(u32, u32), Rc<[Rc<str>]>>,
    /// Shared `Rc<str>` for every name declared by `let`/`const`/class/hoisted function/catch/destructuring,
    /// so re-executing a declaration reuses one allocation. Per Interp: never shared across threads.
    // ponytail: grows with distinct declared names; eval-generated names are unbounded, cap it if that shows.
    names: std::collections::HashSet<Rc<str>, std::hash::BuildHasherDefault<FxHasher>>,
    /// Distinguishes source positions of different `run` calls (spans restart at 1 per parse).
    run_id: u32,
    /// Native bundles registered in this realm (`__thaw_register_native_bundle`); the next id is this + 1.
    pub(crate) native_bundles: u64,
    /// Read-hint slots, one per annotated identifier (`hints.rs`). Slot 0 is never used.
    ident_hints: Vec<hints::HintSlot>,
    /// Hint counters (`THAW_JS_HINT_STATS=1`).
    hint_stats: hints::HintStats,
    /// vm realms (`build(false)`) take their preludes from `run_shared`; host realms parse them each time.
    share_preludes: bool,
    /// A registry-package realm: its user writes to the global object are published to every realm
    /// (`shared_globals.rs`). Off for bare, vm and worker interpreters.
    share_globals: bool,
    /// Oracle mode: every hinted read also runs the by-name lookup and asserts they agree.
    check_hints: bool,
    /// `THAW_JS_COMPILE` mode, `THAW_JS_COMPILE_AFTER` call threshold, `THAW_JS_COMPILE_STATS` report flag.
    compile_mode: compile::CompileMode,
    compile_after: u32,
    /// `THAW_JS_STRICT` rollout switch (see `strict.rs`), and the run ids of builtin (prelude) code, whose
    /// failed writes never throw. `builtin_pending` marks the next run started by `run_builtin`.
    strict_mode: strict::StrictMode,
    builtin_runs: std::collections::HashSet<u32>,
    /// Run ids of preludes parsed once per thread (`run_shared`): their AST outlives every realm, so a function's body
    /// can be shared between realms instead of cloned (`shared_body`).
    shared_runs: std::collections::HashSet<u32>,
    builtin_pending: bool,
    /// Set by `run_main_source`, consumed by the next `run_global`: its top-level loops may run compiled
    /// (`compile::Interp::run_loop_outlined`).
    outline_main: bool,
    compile_stats: bool,
    /// Set by a prelude install that opts out of compilation (`web/console.rs`): the closures it creates get
    /// `FuncDef::no_compile`.
    no_compile_define: bool,
    cstats: compile::Stats,
    /// Recycled slot buffers of compiled calls (`compile/run.rs`); at most `FRAME_POOL_CAP` entries, all empty.
    frame_pool: Vec<Vec<Value>>,
    /// Recycled argument buffers of compiled calls (`compile/call.rs`); at most `ARG_POOL_CAP` entries, all empty.
    arg_pool: Vec<Vec<Value>>,
    /// Process-unique id of this realm: tags the zlib jobs it starts so only it collects their results.
    pub(crate) realm_id: usize,
    /// A `node:vm` context realm: its natives run on this realm's Interp whoever calls them.
    pub(crate) is_vm: bool,
    /// A context realm's script scope (`scope -> with(sandbox) -> global`), once it has run a sandboxed script: code the
    /// realm compiles at run time (the `Function` constructor) resolves free names through it.
    pub(crate) vm_script: Option<Rc<Scope>>,
    depth: usize,
    /// Closures being run, innermost last, with whether the call constructs (`call_frames.rs`).
    pub(crate) call_frames: Vec<CallFrame>,
    /// Index in `call_frames` where the running coroutine's own segment starts (0 on the host). Marks
    /// taken by call sites are relative to it, so a coroutine resumed at another depth still truncates
    /// only its own frames (`call_frames.rs`).
    pub(crate) frame_base: usize,
    /// Addresses of the arrays/objects whose native walk is in progress (`join`, `inspect`): meeting one
    /// again means the value contains itself. Shared guard for every native recursion over user objects.
    walking: Vec<usize>,
    /// The members of `walking`: membership in a deep walk is O(1), not a scan of the stack.
    walking_set: std::collections::HashSet<usize>,
    /// Address of the object a `[Circular *1]` pointed back to (inspect prints `<ref *1>` on it).
    circular_target: Option<usize>,
    /// Call-depth cap; replaced by the stack-address check once `configure_stack` was called.
    max_depth: usize,
    /// Lowest stack address JS calls may reach (0 = not configured).
    pub(crate) stack_limit: usize,
    /// How many thrown errors are being built right now (see `throw_error`).
    error_nest: usize,
    /// Lines written by `console.log` (kept for tests and embedders).
    pub out: Vec<String>,
    /// Lines written by `console.error` / `console.warn`.
    pub err: Vec<String>,
    pub(crate) rt: eventloop::Rt,
    /// Host objects a vm realm shares (`Intl`, ...): teardown leaves them alone, the host still owns them.
    pub(crate) vm_shared: Vec<Obj>,
    /// The filename of the `node:vm` script running in this realm, set and restored around each run (vm.rs).
    /// Errors made meanwhile carry it in `stack`, and a SyntaxError gets the file header.
    pub(crate) script_filename: Option<Rc<str>>,
    /// When a `node:vm` run with a timeout must stop (vm.rs `arm`), and the timeout in ms.
    pub(crate) deadline: Option<std::time::Instant>,
    pub(crate) dl_ms: u64,
    /// The deadline has passed: sticky, so later checks and `catch` keep seeing the timeout.
    pub(crate) dl_hit: bool,
    pub(crate) dl_tick: u32,
    /// Safe points left before the next look at interrupts, the heap limit and the clock.
    quick_budget: u8,
    /// Set by a worker's parent thread (worker.rs `terminate`): checked by `check_interrupt`.
    pub(crate) interrupt: Option<std::sync::Arc<std::sync::atomic::AtomicBool>>,
    /// Worker threads this Interp spawned, and its own parent channel on a worker thread (worker.rs).
    pub(crate) worker: worker::WorkerState,
    /// Run once per loop turn after the timers (host.rs sets it for the compiled terminal loop, which also
    /// drains native continuations). Returns true when it made progress, so the loop re-checks without sleeping.
    pub(crate) turn_hook: Option<fn(&mut Interp) -> bool>,
    /// Host time slice for the terminal multi-package loop (host.rs): past this instant the loop yields when
    /// another package has work. None (default) means run to quiescence.
    pub(crate) slice_end: Option<std::time::Instant>,
    /// Set by `loop_inner` when it returned because the slice ended, not because the loop went idle.
    pub(crate) yielded: bool,
    /// One `loop_inner` turn for due unref'd timers/immediates: something outside this realm (a native `http.Server`)
    /// keeps the process alive, and Node runs them then.
    pub(crate) unrefed_turn: bool,
    /// Function values made for compiled callbacks, by callback id (host.rs `callback_value`): stable identity.
    pub(crate) callback_values: HashMap<usize, Value>,
    /// Functions of releasable callbacks, held weakly: the function's lease frees the callback slot when
    /// the last JS reference goes (host.rs `callback_value`). Dead entries are purged as the map grows.
    pub(crate) callback_weak: HashMap<usize, Weak<ObjData>>,
    pub(crate) callback_weak_purge_at: usize,
    /// One thaw-js Error per native Error id, so a native Error that crosses twice is the same object
    /// (`error_object`). Entries of reclaimed native Errors go in `purge_native_errors`.
    pub(crate) native_errors: HashMap<u64, NativeError>,
    /// Set while a crossing applies its bag to a cached native Error: those writes are not echoed back.
    pub(crate) native_sync_off: bool,
    /// Native exception packets a thrown carrier names (`\0pkt`, host.rs `packet_error`), by packet id. The
    /// arena keeps packets weakly, so this keeps a carrier's packet resolvable while the carrier lives.
    pub(crate) native_packets:
        HashMap<u64, (Weak<ObjData>, Rc<thaw_arena::exception::ExceptionPacket>)>,
    /// Combined size of `native_errors` and `native_packets` at which they are next purged.
    pub(crate) native_purge_at: usize,
    /// The intrinsic `Symbol` constructor, captured at realm setup (collections.rs `install_collections`), so Rust
    /// never looks `Symbol` up in the global scope. The well-known symbols and the `Symbol.for` registry are
    /// per thread (symbol_table.rs); only a vm realm has its own registry here.
    pub(crate) symbol_ctor: Option<Obj>,
    pub(crate) symbol_registry: Option<Obj>,
    /// Ids of the symbols this realm made: its teardown forgets their native pins (napi_symbols::forget_objects).
    pub(crate) symbols_made: Vec<u64>,
    /// `symbols_made.len()` at which the list is next compacted.
    pub(crate) symbols_made_at: usize,
    /// The intrinsic global `eval`: a call through an identifier `eval` that resolves to it is direct.
    pub(crate) intrinsic_eval: Option<Obj>,
    /// Completion value of the direct eval running at the given call depth (see `note_completion`).
    eval_completion: Option<(usize, Value)>,
    /// `(run id, span.lo)` of the block-level functions whose evaluation assigns their `var` binding (Annex B.3.3).
    annexb_ok: HashSet<(u32, u32)>,
    /// top-level lexical names of strict scripts (their bindings live in a throwaway child scope, so the global
    /// scope cannot see them); only `check_global_declarations` reads it
    strict_script_lex: HashSet<Rc<str>>,
    /// The child scopes of "use strict" scripts that declare let/const/class: their lexical names belong to the
    /// global lexical environment, so a later script or indirect eval resolves them here (`strict_script_slot`).
    strict_script_scopes: Vec<Rc<Scope>>,
}

/// Finds a free use of `arguments` in a function body (not crossing non-arrow functions).
#[derive(Default)]
struct ArgumentsFinder {
    found: bool,
    new_target: bool,
    /// `this` (or `super`) appears in the body, arrows included.
    uses_this: bool,
}

impl Visit for ArgumentsFinder {
    fn visit_ident(&mut self, n: &a::Ident) {
        if &*n.sym == "arguments" {
            self.found = true;
        }
    }
    fn visit_function(&mut self, _: &a::Function) {}
    fn visit_call_expr(&mut self, n: &a::CallExpr) {
        // a direct eval may name `arguments`, `new.target` or `this`: the frame must bind them
        if let a::Callee::Expr(callee) = &n.callee {
            if is_direct_eval(callee) {
                self.found = true;
                self.new_target = true;
                self.uses_this = true;
            }
        }
        n.visit_children_with(self);
    }
    fn visit_this_expr(&mut self, _: &a::ThisExpr) {
        self.uses_this = true;
    }
    fn visit_super(&mut self, _: &a::Super) {
        self.uses_this = true;
    }
    fn visit_meta_prop_expr(&mut self, n: &a::MetaPropExpr) {
        if matches!(n.kind, a::MetaPropKind::NewTarget) {
            self.new_target = true;
        }
    }
    fn visit_member_prop(&mut self, n: &a::MemberProp) {
        if let a::MemberProp::Computed(c) = n {
            c.visit_with(self);
        }
    }
}

impl Interp {
    pub fn new() -> Interp {
        Self::build(true)
    }

    /// A `node:vm` context realm: the ECMAScript globals only. The host-only installers (process, sysio,
    /// node/web modules, crypto, URL, Intl) are skipped; `vm.rs` would hide or discard them anyway.
    pub(crate) fn new_vm_realm() -> Interp {
        Self::build(false)
    }

    /// `host == false` builds a bare ECMAScript realm (see `new_vm_realm`).
    fn build(host: bool) -> Interp {
        let object_proto = new_obj(None, Kind::Plain);
        let mk = |op: &Obj| new_obj(Some(op.clone()), Kind::Plain);
        // Function.prototype is itself callable (typeof "function"), as in JS.
        let function_proto = new_obj(
            Some(object_proto.clone()),
            Kind::Native(Rc::new(
                |_: &mut Interp, _: &Value, _: &[Value]| -> R<Value> { Ok(Value::Undefined) },
            )),
        );
        // Array.prototype is itself an Array exotic object (`Array.isArray` true, length 0)
        let array_proto = new_obj(Some(object_proto.clone()), Kind::Array(vec![]));
        let regexp_proto = mk(&object_proto);
        // String/Number/Boolean.prototype are themselves wrapper objects ("", +0, false)
        let wrap = |v: Value| new_obj(Some(object_proto.clone()), Kind::Wrapper(v));
        let string_proto = wrap(Value::Str("".into()));
        let (number_proto, bool_proto) = (wrap(Value::Number(0.0)), wrap(Value::Bool(false)));
        let mut it = Interp {
            global: Scope::new(None),
            object_proto: object_proto.clone(),
            function_proto,
            array_proto,
            string_proto,
            op_index_cache: std::cell::Cell::new((usize::MAX, false)),
            regexp_proto,
            global_object: new_obj(Some(object_proto.clone()), Kind::Global),
            global_accessors: Vec::new(),
            regex_cache: HashMap::new(),
            last_match: Default::default(),
            number_proto,
            bool_proto,
            fn_cache: FxMap::default(),
            tpl_cache: FxMap::default(),
            sources: FxMap::default(),
            loop_captures: FxMap::default(),
            eval_rhs: FxMap::default(),
            uses_super: FxMap::default(),
            tdz_names: FxMap::default(),
            names: Default::default(),
            run_id: 0,
            native_bundles: 0,
            ident_hints: vec![hints::HintSlot::default()],
            share_preludes: !host,
            share_globals: false,
            hint_stats: hints::HintStats::from_env(),
            check_hints: cfg!(test) || std::env::var_os("THAW_JS_CHECK_HINTS").is_some(),
            // the env is applied at the end of `build`, after the preludes: they are never analysed or counted
            compile_mode: compile::CompileMode::Off,
            compile_after: compile::DEFAULT_AFTER,
            strict_mode: strict::StrictMode::parse(std::env::var("THAW_JS_STRICT").ok().as_deref()),
            builtin_runs: Default::default(),
            shared_runs: Default::default(),
            builtin_pending: false,
            outline_main: false,
            compile_stats: compile::stats_enabled(
                std::env::var("THAW_JS_COMPILE_STATS").ok().as_deref(),
            ),
            no_compile_define: false,
            cstats: compile::Stats::with_level(compile::stats_level(
                std::env::var("THAW_JS_COMPILE_STATS").ok().as_deref(),
            )),
            frame_pool: Vec::new(),
            arg_pool: Vec::new(),
            realm_id: next_realm_id(),
            is_vm: !host,
            vm_script: None,
            depth: 0,
            call_frames: Vec::new(),
            frame_base: 0,
            walking: Vec::new(),
            walking_set: Default::default(),
            circular_target: None,
            max_depth: MAX_DEPTH,
            stack_limit: 0,
            error_nest: 0,
            out: Vec::new(),
            err: Vec::new(),
            rt: Default::default(),
            vm_shared: Vec::new(),
            script_filename: None,
            deadline: None,
            dl_ms: 0,
            dl_hit: false,
            dl_tick: 0,
            quick_budget: 0,
            interrupt: None,
            worker: Default::default(),
            turn_hook: None,
            slice_end: None,
            yielded: false,
            unrefed_turn: false,
            callback_values: HashMap::new(),
            callback_weak: HashMap::new(),
            callback_weak_purge_at: 1024,
            native_errors: HashMap::new(),
            native_sync_off: false,
            native_packets: HashMap::new(),
            native_purge_at: 64,
            symbol_ctor: None,
            symbol_registry: None,
            symbols_made: Vec::new(),
            symbols_made_at: 0,
            intrinsic_eval: None,
            eval_completion: None,
            annexb_ok: HashSet::new(),
            strict_script_lex: HashSet::new(),
            strict_script_scopes: Vec::new(),
        };
        it.global.kind.set(SK_VAR);
        // a top-level script's `this` is globalThis (vm realms do the same in `vm::sub_realm`)
        it.global.set_this(Value::Object(it.global_object.clone()));
        it.global_accessors = it.node_accessor_slots();
        it.install_builtins();
        it.install_call_frames();
        // before the preludes: the Error prelude captures it (a `__thaw_` name is hidden in a vm realm afterwards)
        vm::install_script_file(&mut it);
        it.install_collections();
        it.install_eventloop();
        it.install_generators();
        it.install_bigint();
        it.install_numfmt();
        it.install_proxy();
        builtins::install_util_brand(&mut it);
        it.install_reflect();
        it.run_prelude(builtins::PRELUDE)
            .unwrap_or_else(|_| panic!("thaw-js prelude must evaluate"));
        builtins::mark_error_proto(&mut it);
        it.capture_default_has_instance();
        it.install_legacy_function_props();
        it.run_promise_prelude();
        if host {
            it.install_main_file_loader();
            it.install_esm_convert();
        }
        crate::mem_trace::mem_trace_report("after-core-preludes");
        // the context natives (`ShadowRealm` is built on them); hidden again in a context realm once built
        vm::install(&mut it);
        it.run_prelude(extras::EXTRAS).unwrap_or_else(|e| {
            let why = match &e {
                Ctl::Throw(v) => {
                    let m = it.get(v, "message").unwrap_or(Value::Undefined);
                    it.inspect(&m, true)
                }
                other => format!("{other:?}"),
            };
            panic!("thaw-js extras prelude must evaluate: {why}")
        });
        crate::mem_trace::mem_trace_report("extras");
        it.install_array_iteration();
        crate::mem_trace::mem_trace_report("array-iteration");
        it.install_typed();
        crate::mem_trace::mem_trace_report("typed");
        it.install_buffer();
        crate::mem_trace::mem_trace_report("buffer");
        if host {
            // mem_trace: each report line is the heap after that installer (per-prelude cost)
            it.install_sysio();
            crate::mem_trace::mem_trace_report("sysio");
            it.install_process_stdin();
            crate::mem_trace::mem_trace_report("process-stdin");
            it.install_process_members_js();
            crate::mem_trace::mem_trace_report("process-members");
            it.install_ipc_if_marked(std::env::var_os(ipc::MARKER).as_deref());
            crate::mem_trace::mem_trace_report("install-ipc");
            napi_bridge::install(&mut it);
            crate::mem_trace::mem_trace_report("napi_bridge");
            net_bindings::install(&mut it);
            crate::mem_trace::mem_trace_report("net");
            worker::install(&mut it);
            crate::mem_trace::mem_trace_report("worker");
            net_bindings::install_dns(&mut it);
            crate::mem_trace::mem_trace_report("dns");
            crate::mem_trace::mem_trace_report("vm");
            zlib::install(&mut it);
            crate::mem_trace::mem_trace_report("zlib");
            #[cfg(feature = "sqlite")]
            sqlite::install(&mut it);
            #[cfg(feature = "tls")]
            tls_bindings::install(&mut it);
            crate::mem_trace::mem_trace_report("tls");
            it.install_fs_host();
            web_dom_exception::install(&mut it);
            crate::mem_trace::mem_trace_report("web_dom_exception");
            web_text_codec::install(&mut it);
            crate::mem_trace::mem_trace_report("web_text_codec");
            web_event_target::install(&mut it);
            crate::mem_trace::mem_trace_report("web_event_target");
            web_messaging::install(&mut it);
            crate::mem_trace::mem_trace_report("web_messaging");
            web_performance::install(&mut it);
            crate::mem_trace::mem_trace_report("web_performance");
            web_test_mock_timers::install(&mut it);
            crate::mem_trace::mem_trace_report("web_test_mock_timers");
            web_worker_stream::install(&mut it);
            crate::mem_trace::mem_trace_report("web_worker_stream");
            web_worker_wire::install(&mut it);
            crate::mem_trace::mem_trace_report("web_worker_wire");
            web_worker_threads::install(&mut it);
            crate::mem_trace::mem_trace_report("web_worker_threads");
            web_abort::install(&mut it);
            crate::mem_trace::mem_trace_report("web_abort");
            web_blob::install(&mut it);
            crate::mem_trace::mem_trace_report("web_blob");
            web_fetch::install(&mut it);
            crate::mem_trace::mem_trace_report("web_fetch");
            web_streams::install(&mut it);
            crate::mem_trace::mem_trace_report("web_streams");
            web_async_hooks::install(&mut it);
            crate::mem_trace::mem_trace_report("web_async_hooks");
            web_wasm::install(&mut it);
            crate::mem_trace::mem_trace_report("web_wasm");
            web_crypto::install(&mut it);
            crate::mem_trace::mem_trace_report("web_crypto");
            web_navigator::install(&mut it);
            crate::mem_trace::mem_trace_report("web_navigator");
            web_websocket::install(&mut it);
            crate::mem_trace::mem_trace_report("web_websocket");
            node_crypto::install(&mut it);
            crate::mem_trace::mem_trace_report("node_crypto");
            it.install_url_native();
            it.install_url();
            crate::mem_trace::mem_trace_report("url");
            // host realm only: a vm context's global keeps the plain `Object` tag, as in Node
            it.run_builtin("Object.defineProperty(globalThis, Symbol.toStringTag, { value: 'global', configurable: true });")
                .unwrap_or_else(|_| panic!("thaw-js globalThis tag must install"));
            #[cfg(feature = "intl")]
            it.install_intl();
            crate::mem_trace::mem_trace_report("intl");
            it.install_temporal();
            crate::mem_trace::mem_trace_report("host-tail");
        }
        it.run_prelude(extras::EXTRAS_LATE)
            .unwrap_or_else(|_| panic!("thaw-js late extras prelude must evaluate"));
        crate::mem_trace::mem_trace_report("extras-late");
        web_console::install(&mut it);
        crate::mem_trace::mem_trace_report("console");
        it.apply_builtin_table();
        it.throw_type_error_fn();
        crate::mem_trace::mem_trace_report("builtin-table");
        it.mark_methods_non_constructors();
        // Array.prototype methods are generic: a wrapper object (`new Boolean(true)` with `length`) is their receiver itself
        for p in it.array_proto.raw_props.borrow().iter() {
            if let Slot::Data(Value::Object(f)) = &p.slot {
                if matches!(&*f.kind.borrow(), Kind::Native(_)) {
                    f.raw_this.set(true);
                }
            }
        }
        it.order_array_proto();
        // the preludes redefine `navigator`, `crypto` and `performance` as data; their Node form is an
        // accessor, so only a redefinition by user code counts (`node_accessor`)
        it.global.clear_redefined();
        // user code only: the env turns the compiler on after the preludes ran (`Interp::with_compile_mode` overrides)
        let env_mode = std::env::var("THAW_JS_COMPILE").ok();
        compile::CompileMode::warn_unknown(env_mode.as_deref());
        it.compile_mode = compile::CompileMode::parse(env_mode.as_deref());
        it.compile_after =
            compile::parse_after(std::env::var("THAW_JS_COMPILE_AFTER").ok().as_deref());
        crate::mem_trace::mem_trace_report("after-build");
        crate::gc::arm_for_thread();
        it
    }

    /// The embedder promises that roughly `bytes` of stack are available from here: recursion is
    /// then limited by actual stack use (a `RangeError`) instead of a fixed call depth.
    pub fn configure_stack(&mut self, bytes: usize) {
        let marker = 0u8;
        let here = &marker as *const u8 as usize;
        self.stack_limit = here.saturating_sub(bytes.saturating_sub(bytes / 8 + (4 << 20)));
        self.max_depth = 200_000;
    }

    /// Errors with `Ctl::Exit(1)` once the parent of this worker has asked it to terminate. Not catchable by JS.
    #[inline]
    pub(crate) fn check_interrupt(&self) -> R<()> {
        worker::serve_cpu_if_requested(self);
        if let Some(flag) = &self.interrupt {
            if flag.load(std::sync::atomic::Ordering::Relaxed) {
                return Err(Ctl::Exit(1));
            }
        }
        // a worker over its heap limit stops here too (`heap_limit`; the sentinel is not a JS exit code)
        if heap_limit::tripped() {
            return Err(Ctl::Exit(heap_limit::OOM_EXIT));
        }
        Ok(())
    }

    /// Errors with `ERR_SCRIPT_EXECUTION_TIMEOUT` once the `node:vm` deadline has passed. Clock reads
    /// are sampled every 1024 checks. Also the point where a worker's interrupt is observed.
    #[inline]
    pub(crate) fn check_deadline(&mut self) -> R<()> {
        if crate::gc_registry::due() {
            self.gc_safe_point();
        }
        // interrupts, the heap limit and the clock are asynchronous events: looking every few safe points is as good
        // as looking at each one (the collector's own flag above is still read every time)
        if self.quick_budget != 0 {
            self.quick_budget -= 1;
            return Ok(());
        }
        self.quick_budget = 7;
        self.check_async_events()
    }

    #[inline(never)]
    fn check_async_events(&mut self) -> R<()> {
        self.check_interrupt()?;
        let Some(d) = self.deadline else {
            return Ok(());
        };
        self.dl_tick = self.dl_tick.wrapping_add(1);
        if !self.dl_hit && self.dl_tick & 1023 != 0 {
            return Ok(());
        }
        if !self.dl_hit && std::time::Instant::now() < d {
            return Ok(());
        }
        self.dl_hit = true;
        // once expired every safe point throws
        self.quick_budget = 0;
        // building the Error calls `call`, which would come back here: take the deadline meanwhile
        self.deadline = None;
        let r = self.throw_error::<()>(
            "Error",
            &format!("Script execution timed out after {}ms", self.dl_ms),
        );
        self.deadline = Some(d);
        if let Err(Ctl::Throw(Value::Object(o))) = &r {
            put(o, "code", Value::str("ERR_SCRIPT_EXECUTION_TIMEOUT"));
        }
        r
    }

    #[inline]
    pub(crate) fn too_deep(&self) -> bool {
        if self.depth >= self.max_depth {
            return true;
        }
        let marker = 0u8;
        let sp = &marker as *const u8 as usize;
        // below the configured limit is only deep if this thread's own stack agrees: compiled code may
        // enter from a thread other than the one that configured the limit (an async continuation)
        self.stack_limit != 0 && sp < self.stack_limit && !thread_stack_has_room(sp)
    }

    /// `RangeError` once the stack guard trips. For natives that recurse without going through `call_as`
    /// (JSON, join, the parser front door): they call this at each recursive step.
    #[inline]
    pub(crate) fn check_stack(&mut self) -> R<()> {
        if self.too_deep() {
            return self.throw_error("RangeError", STACK_OVERFLOW);
        }
        Ok(())
    }

    pub(crate) fn native(
        &self,
        f: impl Fn(&mut Interp, &Value, &[Value]) -> R<Value> + 'static,
    ) -> Value {
        if self.is_vm {
            // a context's native runs on the context's own Interp when another realm calls it
            let tag = vm::tag_of(self.realm_id);
            let inner: NativeFn = Rc::new(f);
            let o = new_obj(
                Some(self.function_proto.clone()),
                Kind::Native(Rc::new(move |it, this, args| {
                    vm::call_native_in(it, tag, &inner, this, args)
                })),
            );
            o.realm_tag.set(tag);
            return Value::Object(o);
        }
        Value::Object(new_obj(
            Some(self.function_proto.clone()),
            Kind::Native(Rc::new(f)),
        ))
    }

    pub(crate) fn set_native(
        &self,
        target: &Obj,
        name: &str,
        f: impl Fn(&mut Interp, &Value, &[Value]) -> R<Value> + 'static,
    ) {
        let v = self.native(f);
        if let Value::Object(fo) = &v {
            // the String methods that dispatch to a `Symbol.*` method pass the receiver object itself (a String
            // object stays an object there; ToString runs afterwards)
            if Rc::ptr_eq(target, &self.object_proto)
                || (Rc::ptr_eq(target, &self.string_proto)
                    && matches!(
                        name,
                        "replace" | "replaceAll" | "match" | "search" | "split"
                    ))
            {
                fo.raw_this.set(true);
            }
        }
        put_hidden(target, name, v);
    }

    pub(crate) fn array(&self, items: Vec<Value>) -> Value {
        Value::Object(new_obj(Some(self.array_proto.clone()), Kind::Array(items)))
    }

    /// An `arguments` object: an ordinary object with indexed copies of the call's arguments (the parameters are not
    /// aliased), `length`, `Symbol.iterator` (`Array.prototype.values`) and `callee` (the function when sloppy, a
    /// thrower accessor when strict).
    pub(crate) fn make_arguments(
        &mut self,
        args: &[Value],
        callee: &Value,
        strict: bool,
    ) -> R<Value> {
        let o = self.plain();
        o.arguments_obj.set(true);
        for (i, v) in args.iter().enumerate() {
            put(&o, &i.to_string(), v.clone());
        }
        put_with(
            &o,
            "length",
            Value::Number(args.len() as f64),
            true,
            false,
            true,
        );
        if self.rt.args_iter.is_none() {
            let sym = self
                .lookup(&self.global.clone(), "Symbol")
                .unwrap_or(Value::Undefined);
            let tag = self.get(&sym, "iterator")?;
            let key = self.key_of(&tag);
            let values = self.get(&Value::Object(self.array_proto.clone()), "values")?;
            self.rt.args_iter = Some((key, values));
        }
        if let Some((key, values)) = self.rt.args_iter.clone() {
            put_with(&o, &key, values, true, false, true);
        }
        if strict {
            let t = Some(self.throw_type_error_fn());
            let mut props = o.raw_props.borrow_mut();
            push_prop(
                &o,
                &mut props,
                Prop {
                    key: "callee".into(),
                    slot: Slot::Accessor {
                        get: t.clone().map(Box::new),
                        set: t.map(Box::new),
                    },
                    enumerable: false,
                    writable: false,
                    configurable: false,
                },
            );
        } else {
            put_with(&o, "callee", callee.clone(), true, false, true);
        }
        Ok(Value::Object(o))
    }

    pub(crate) fn plain(&self) -> Obj {
        new_obj(Some(self.object_proto.clone()), Kind::Plain)
    }

    /// A plain object whose property storage holds exactly `n` entries before it grows.
    pub(crate) fn plain_with_capacity(&self, n: usize) -> Obj {
        let o = self.plain();
        reserve_props(&o, n);
        o
    }

    /// Global binding `name` as an own property of `globalThis`, or None when it is not one.
    pub(crate) fn global_prop(&self, name: &str) -> Option<GlobalProp> {
        let vars = self.global.vars.borrow();
        let Some(b) = vars.get(name) else {
            // a property defined on the global object itself (not a binding)
            return self
                .global_object
                .raw_props
                .borrow()
                .iter()
                .find(|p| &*p.key == name)
                .map(|p| GlobalProp {
                    slot: p.slot.clone(),
                    enumerable: p.enumerable,
                    writable: p.writable,
                    configurable: p.configurable,
                });
        };
        let b = global_view(&vars, name, b);
        let (enumerable, writable, configurable) = global_view_flags(name, b)?;
        let accessor = node_accessor(name, b).and_then(|_| {
            self.global_accessors
                .iter()
                .find(|(n, _)| *n == name)
                .map(|(_, s)| s.clone())
        });
        Some(GlobalProp {
            slot: accessor.unwrap_or_else(|| Slot::Data(b.value.clone())),
            enumerable,
            writable,
            configurable,
        })
    }

    /// The accessor pair of each `NODE_ACCESSOR_GLOBALS` name. The functions are created once, so every
    /// descriptor of a name carries the same `get`/`set`.
    fn node_accessor_slots(&self) -> Vec<(&'static str, Slot)> {
        NODE_ACCESSOR_GLOBALS
            .iter()
            .map(|a| {
                let name = a.name;
                let checks_receiver = a.checks_receiver;
                let get = self.accessor_fn(a.get, 0.0, move |it, this, _| {
                    let global_receiver = matches!(this, Value::Object(o) if matches!(&*o.kind.borrow(), Kind::Global));
                    if checks_receiver && !matches!(this, Value::Undefined | Value::Null) && !global_receiver {
                        return it.throw_error(
                            "TypeError",
                            "Value of \"this\" must be of type nullish or must be the global object",
                        );
                    }
                    Ok(it.global.vars.borrow().get(name).map_or(Value::Undefined, |b| b.value.clone()))
                });
                let set = a.set.map(|s| {
                    self.accessor_fn(s, 1.0, move |it, _, args| {
                        let v = args.first().cloned().unwrap_or(Value::Undefined);
                        let wrote = it.global.vars.borrow_mut().get_mut(name).map(|b| b.value = v);
                        if wrote.is_some() {
                            it.publish_global(name);
                        }
                        Ok(Value::Undefined)
                    })
                });
                (name, Slot::Accessor { get: Some(Box::new(get)), set: set.map(Box::new) })
            })
            .collect()
    }

    /// A native accessor function named `name` with `length` (V8's descriptor names and lengths).
    fn accessor_fn(
        &self,
        name: &str,
        length: f64,
        f: impl Fn(&mut Interp, &Value, &[Value]) -> R<Value> + 'static,
    ) -> Value {
        let v = self.native(f);
        if let Value::Object(o) = &v {
            put_with(o, "length", Value::Number(length), false, false, true);
            put_with(o, "name", Value::str(name), false, false, true);
        }
        v
    }

    /// Whether global `name` is a getter-only accessor global still in accessor form: a write to it is
    /// refused (`strict.rs`), as Node's `navigator` and `crypto` refuse one.
    fn global_refuses_writes(&self, name: &str) -> bool {
        NODE_ACCESSOR_GLOBALS
            .iter()
            .any(|a| a.name == name && a.set.is_none())
            && self
                .global
                .vars
                .borrow()
                .get(name)
                .is_some_and(|b| node_accessor(name, b).is_some())
    }

    /// The names `globalThis` shows as own properties, in binding order; `enumerable_only` keeps the
    /// ones `Object.keys` lists.
    pub(crate) fn global_view_names(&self, enumerable_only: bool) -> Vec<Rc<str>> {
        let vars = self.global.vars.borrow();
        vars.list
            .iter()
            .filter(|(k, b)| {
                let v = global_view(&vars, k, b);
                global_view_flags(k, v).is_some_and(|(e, _, _)| e || !enumerable_only)
            })
            .map(|(k, _)| k.clone())
            .collect()
    }

    /// The own string keys of the global object: its bindings, then its raw properties (not shadowed by a
    /// binding, not hidden). `enumerable_only` keeps the ones `Object.keys` lists.
    pub(crate) fn global_own_names(&self, enumerable_only: bool) -> Vec<Rc<str>> {
        let mut names = self.global_view_names(enumerable_only);
        let vars = self.global.vars.borrow();
        for p in self.global_object.raw_props.borrow().iter() {
            if p.key.starts_with("@@") || hidden_global_name(&p.key) || vars.contains_key(&p.key) {
                continue;
            }
            if enumerable_only && !p.enumerable {
                continue;
            }
            names.push(p.key.clone());
        }
        names
    }

    // ----- introspection for the feature scan -----

    pub fn global_names(&self) -> Vec<String> {
        let mut names: Vec<String> = self
            .global
            .vars
            .borrow()
            .keys()
            .map(|k| k.to_string())
            .collect();
        names.extend(
            self.object_proto
                .raw_props
                .borrow()
                .iter()
                .map(|p| p.key.to_string()),
        );
        names.extend(
            self.global_object
                .raw_props
                .borrow()
                .iter()
                .map(|p| p.key.to_string()),
        );
        names
    }

    /// True for a global holding an object/function whose members the scan can check.
    pub fn is_builtin_global(&self, name: &str) -> bool {
        matches!(self.lookup(&self.global, name), Some(Value::Object(_)))
    }

    pub fn builtin_member_exists(&self, global: &str, member: &str) -> bool {
        match self.lookup(&self.global, global) {
            Some(Value::Object(o)) if matches!(&*o.kind.borrow(), Kind::Global) => {
                self.lookup(&self.global, member).is_some() || find_in_chain(&o, member).is_some()
            }
            Some(Value::Object(o)) => {
                find_in_chain(&o, member).is_some()
                    || member == "prototype"
                    || member == "length"
                    || member == "name"
            }
            _ => true,
        }
    }

    /// Every property name reachable on a builtin object or prototype (for `x.m()` heuristics).
    pub fn known_method_names(&self) -> Vec<String> {
        let mut names: Vec<String> = Vec::new();
        let mut objs: Vec<Obj> = vec![
            self.object_proto.clone(),
            self.function_proto.clone(),
            self.array_proto.clone(),
            self.string_proto.clone(),
            self.regexp_proto.clone(),
        ];
        names.extend(self.global.vars.borrow().keys().map(|k| k.to_string()));
        for v in self.global.vars.borrow().values() {
            if let Value::Object(o) = &v.value {
                objs.push(o.clone());
                if let Some((Slot::Data(Value::Object(p)), _)) = find_own(o, "prototype") {
                    objs.push(p);
                }
                // namespace members such as `Intl.DateTimeFormat.prototype`
                let members: Vec<Value> = o
                    .props()
                    .borrow()
                    .iter()
                    .filter_map(|p| match &p.slot {
                        Slot::Data(Value::Object(m)) => Some(Value::Object(m.clone())),
                        _ => None,
                    })
                    .collect();
                for m in members {
                    if let Value::Object(m) = m {
                        if let Some((Slot::Data(Value::Object(p)), _)) = find_own(&m, "prototype") {
                            objs.push(p);
                        }
                    }
                }
            }
        }
        for o in objs {
            // inherited methods count too (`%TypedArray%.prototype.subarray` on `Uint8Array.prototype`)
            let mut cur = Some(o);
            while let Some(o) = cur {
                names.extend(o.raw_props.borrow().iter().map(|p| p.key.to_string()));
                cur = o.proto.borrow().clone();
            }
        }
        names.extend(
            [
                "next",
                "return",
                "throw",
                "require",
                "enqueue",
                "releaseLock",
                "ref",
                "unref",
                "hasRef",
                "refresh",
            ]
            .map(String::from),
        ); // iterator protocol / `module.require` (user-defined) / stream controller and reader methods / timer handles
        names
    }

    /// Node 22's own-key order of `Array.prototype` after `length` (which `getOwnPropertyNames` lists first).
    /// The methods are installed by several passes in other orders, so they are sorted once at the end.
    fn order_array_proto(&self) {
        const NODE_ORDER: &[&str] = &[
            "constructor",
            "at",
            "concat",
            "copyWithin",
            "fill",
            "find",
            "findIndex",
            "findLast",
            "findLastIndex",
            "lastIndexOf",
            "pop",
            "push",
            "reverse",
            "shift",
            "unshift",
            "slice",
            "sort",
            "splice",
            "includes",
            "indexOf",
            "join",
            "keys",
            "entries",
            "values",
            "forEach",
            "filter",
            "flat",
            "flatMap",
            "map",
            "every",
            "some",
            "reduce",
            "reduceRight",
            "toReversed",
            "toSorted",
            "toSpliced",
            "with",
            "toLocaleString",
            "toString",
        ];
        let ap = &self.array_proto;
        // stable: keys Node does not list (none today) keep their place at the end
        ap.raw_props.borrow_mut().sort_by_key(|p| {
            NODE_ORDER
                .iter()
                .position(|k| **k == *p.key)
                .unwrap_or(usize::MAX)
        });
        *ap.raw_props.index.borrow_mut() = None;
    }

    // ----- conversions -----

    pub fn to_str(&mut self, v: &Value) -> JsStr {
        match v {
            Value::Undefined | Value::Hole => "undefined".into(),
            Value::Null => "null".into(),
            Value::Bool(b) => if *b { "true" } else { "false" }.into(),
            Value::Number(n) => number_to_string(*n).into(),
            Value::Str(s) => s.clone(),
            Value::BigInt(b) => b.to_string().into(),
            Value::Object(_) => {
                if let Ok(p) = self.primitive_of(v, extras::Hint::String) {
                    return self.to_str(&p);
                }
                if v.is_callable() {
                    "function".into()
                } else {
                    "[object Object]".into()
                }
            }
        }
    }

    pub fn num(&mut self, v: &Value) -> f64 {
        match v {
            Value::Undefined | Value::Hole => f64::NAN,
            Value::Null => 0.0,
            Value::Bool(b) => *b as u8 as f64,
            Value::Number(n) => *n,
            Value::Str(s) => string_to_number(s),
            Value::BigInt(b) => num_traits::ToPrimitive::to_f64(&**b).unwrap_or(f64::NAN),
            Value::Object(_) => match self.primitive_of(v, extras::Hint::Number) {
                Ok(p) => self.num(&p),
                Err(_) => f64::NAN,
            },
        }
    }

    /// Starts a native walk of `o`. `false` when `o` is already being walked, i.e. the walk reached
    /// a cycle: the caller stops there. Every `true` must be paired with `leave_walk`.
    pub(crate) fn enter_walk(&mut self, o: &Obj) -> bool {
        let addr = Rc::as_ptr(o) as usize;
        if !self.walking_set.insert(addr) {
            return false;
        }
        self.walking.push(addr);
        true
    }

    pub(crate) fn leave_walk(&mut self) {
        if let Some(addr) = self.walking.pop() {
            self.walking_set.remove(&addr);
        }
    }

    /// ToString for `+` and template literals: a Symbol throws there (`String(sym)` still gives `Symbol(desc)`).
    pub(crate) fn reject_symbol_operand(&mut self, v: &Value) -> R<()> {
        if is_symbol_object(v) {
            return self.throw_error("TypeError", "Cannot convert a Symbol value to a string");
        }
        Ok(())
    }

    /// ToString (spec), fallible: a Symbol throws a TypeError and an abrupt ToPrimitive propagates.
    /// `to_str` stays the infallible form for host code and printing.
    pub(crate) fn tostr(&mut self, v: &Value) -> R<JsStr> {
        if let Value::Str(s) = v {
            return Ok(s.clone());
        }
        let p = match v {
            Value::Object(_) if !is_symbol_object(v) => {
                self.primitive_of(v, extras::Hint::String)?
            }
            _ => v.clone(),
        };
        self.reject_symbol_operand(&p)?;
        Ok(self.to_str(&p))
    }

    /// ToNumeric as a float, fallible: a Symbol throws a TypeError and an abrupt ToPrimitive propagates; a
    /// BigInt converts (`Number(1n)`), the operators reject mixed BigInt/Number before they get here.
    pub(crate) fn tonum_numeric(&mut self, v: &Value) -> R<f64> {
        let p = match v {
            Value::Object(_) if !is_symbol_object(v) => {
                self.primitive_of(v, extras::Hint::Number)?
            }
            _ => v.clone(),
        };
        if is_symbol_object(&p) {
            return self.throw_error("TypeError", "Cannot convert a Symbol value to a number");
        }
        Ok(self.num(&p))
    }

    /// ToNumber (spec), fallible: a Symbol or a BigInt throws a TypeError, an abrupt ToPrimitive propagates.
    /// `num` stays the infallible form for host code.
    pub(crate) fn tonum(&mut self, v: &Value) -> R<f64> {
        if let Value::Number(n) = v {
            return Ok(*n);
        }
        let p = match v {
            Value::Object(_) if !is_symbol_object(v) => {
                self.primitive_of(v, extras::Hint::Number)?
            }
            _ => v.clone(),
        };
        if is_symbol_object(&p) {
            return self.throw_error("TypeError", "Cannot convert a Symbol value to a number");
        }
        if let Value::BigInt(_) = p {
            return self.throw_error("TypeError", "Cannot convert a BigInt value to a number");
        }
        Ok(self.num(&p))
    }

    /// `to_str`, fallible: a nested array recurses through `try_join`, and an exception thrown by a
    /// user `toString` / `valueOf` / `@@toPrimitive` propagates (ToString(object) in Node).
    pub(crate) fn try_to_str(&mut self, v: &Value) -> R<JsStr> {
        if let Value::Object(_) = v {
            let p = self.primitive_of(v, extras::Hint::String)?;
            // ToString of a boxed Symbol whose ToPrimitive gives the symbol itself throws (a bare symbol is
            // stringified by the caller, as `String(sym)` does)
            if is_symbol_object(&p) && !is_symbol_object(v) {
                return self.throw_error("TypeError", "Cannot convert a Symbol value to a string");
            }
            return Ok(self.to_str(&p));
        }
        Ok(self.to_str(v))
    }

    /// `Array.prototype.join`, fallible: a nested array past the stack guard is a `RangeError`, as in Node.
    pub(crate) fn try_join(&mut self, this: &Value, sep: &str) -> R<JsStr> {
        let Value::Object(o) = this else {
            return Ok("".into());
        };
        if let Some(items) = self.proxy_array_elements(this)? {
            return self.join_items(&items, sep).map(Into::into);
        }
        // a hole reads through `Array.prototype` / `Object.prototype` when they carry an index
        let hole_through_chain = builtins::hole_reads_chain(self, this);
        if hole_through_chain || !matches!(&*o.kind.borrow(), Kind::Array(_)) {
            // a generic array-like: `length` (ToLength), then each index through [[Get]]
            if !self.enter_walk(o) {
                return Ok("".into());
            }
            let out = (|| {
                let length = self.get(this, "length")?;
                let n = self.tonum(&length)?;
                let n = if n.is_nan() {
                    0.0
                } else {
                    n.trunc().clamp(0.0, 9007199254740991.0)
                };
                if n > 50_000_000.0 {
                    return self.throw_error("RangeError", "Invalid string length");
                }
                let mut items = Vec::with_capacity(n as usize);
                for k in 0..n as usize {
                    items.push(self.get_index(this, k)?);
                }
                self.join_items(&items, sep)
            })();
            self.leave_walk();
            return out.map(Into::into);
        }
        // ES: an array that reaches itself joins that reference as the empty string
        if !self.enter_walk(o) {
            return Ok("".into());
        }
        // the walk entry is popped on every path, the error ones included
        let out = if o.is_exotic() {
            self.exotic_items(this)
                .and_then(|items| self.join_items(&items, sep))
        } else {
            let items = match &*o.kind.borrow() {
                Kind::Array(v) => v.clone(),
                _ => Vec::new(),
            };
            self.join_items(&items, sep)
        };
        self.leave_walk();
        out.map(Into::into)
    }

    /// The elements of `this` when it is a Proxy over an array (a native-array view), each read
    /// through the proxy's traps (`length`, then each index), as `Array.prototype` methods do on a
    /// proxy; `None` for anything else.
    pub(crate) fn proxy_array_elements(&mut self, this: &Value) -> R<Option<Vec<Value>>> {
        let Value::Object(o) = this else {
            return Ok(None);
        };
        if !matches!(&*o.kind.borrow(), Kind::Proxy(_)) {
            return Ok(None);
        }
        let is_array = matches!(
            &self.proxy_unwrap(this, "isArray")?,
            Value::Object(t) if matches!(&*t.kind.borrow(), Kind::Array(_))
        );
        if !is_array {
            return Ok(None);
        }
        let length = self.get(this, "length")?;
        let len = self.num(&length).clamp(0.0, MAX_DENSE_ARRAY_LEN as f64);
        let mut out = Vec::with_capacity(len as usize);
        for k in 0..len as usize {
            out.push(self.get_index(this, k)?);
        }
        Ok(Some(out))
    }

    /// The elements of exotic array `this`, each read through [[Get]] so accessors run and holes chain up.
    // ponytail: O(length) like V8's generic join; a length past the dense ceiling stays a RangeError
    pub(crate) fn exotic_items(&mut self, this: &Value) -> R<Vec<Value>> {
        let len = match this {
            Value::Object(o) => match &*o.kind.borrow() {
                Kind::Array(items) => array_length(o, items.len()),
                _ => 0.0,
            },
            _ => 0.0,
        };
        if len > MAX_DENSE_ARRAY_LEN as f64 {
            return self.throw_error("RangeError", "Invalid array length");
        }
        let mut out = Vec::with_capacity(len as usize);
        for k in 0..len as usize {
            out.push(self.get_index(this, k)?);
        }
        Ok(out)
    }

    pub(crate) fn join_items(&mut self, items: &[Value], sep: &str) -> R<String> {
        self.check_stack()?;
        let mut out = String::new();
        for (i, v) in items.iter().enumerate() {
            if i > 0 {
                builtins::push_joined(&mut out, sep);
            }
            if !matches!(v, Value::Undefined | Value::Null | Value::Hole) {
                builtins::push_joined(&mut out, &self.try_to_str(v)?);
            }
        }
        Ok(out)
    }

    /// The string `Symbol.toStringTag` of a plain object on `Object.prototype` (Node prints it as
    /// `Object [Tag] {..}`); `None` for anything else.
    pub(crate) fn tagged_plain(&mut self, o: &Obj) -> Option<Rc<str>> {
        if !matches!(&*o.kind.borrow(), Kind::Plain) {
            return None;
        }
        let on_object_proto = o
            .proto
            .borrow()
            .as_ref()
            .is_none_or(|q| Rc::ptr_eq(q, &self.object_proto));
        if !on_object_proto {
            return None;
        }
        let key = self.well_known_key("toStringTag");
        match find_in_chain(o, &key) {
            Some(Slot::Data(Value::Str(tag))) => Some(tag.into_rc()),
            _ => None,
        }
    }

    /// `console.log`-style rendering (a small subset of Node's util.inspect).
    pub fn inspect(&mut self, v: &Value, top: bool) -> String {
        match v {
            Value::Str(s) if top => s.to_string(),
            Value::Str(s) => format!("'{s}'"),
            Value::Object(o) if o.arguments_obj.get() => {
                let n = match self.get(v, "length") {
                    Ok(Value::Number(n)) => n as usize,
                    _ => 0,
                };
                let items: Vec<Value> = (0..n)
                    .map(|i| self.get(v, &i.to_string()).unwrap_or(Value::Undefined))
                    .collect();
                let arr = self.array(items);
                format!("[Arguments] {}", self.inspect(&arr, false))
            }
            Value::Object(o) => {
                // inspect cannot throw: past the stack guard a nested value prints as a placeholder
                if self.too_deep() {
                    return if matches!(&*o.kind.borrow(), Kind::Array(_)) {
                        "[Array]"
                    } else {
                        "[Object]"
                    }
                    .into();
                }
                let proxied = match &*o.kind.borrow() {
                    Kind::Proxy(p) => Some((p.target.clone(), p.env_view)),
                    _ => None,
                };
                if let Some((target, env_view)) = proxied {
                    if env_view {
                        return self.inspect(&Value::Object(self.process_env_view()), top);
                    }
                    return self.inspect(&target, top);
                }
                // a `nodejs.util.inspect.custom` method's string stands for the value, nested or not
                // ponytail: nested custom text gets console.log's fixed depth 2 and breakLength 80
                if let Ok(Some(text)) = host::console_custom_text(self, v) {
                    return text;
                }
                enum K {
                    Arr(Vec<Value>),
                    Fun,
                    Re,
                    Prom,
                    Bytes(String),
                    Plain,
                }
                let kind = match &*o.kind.borrow() {
                    Kind::Array(items) => K::Arr(items.clone()),
                    Kind::Closure { .. } | Kind::Native(_) => K::Fun,
                    Kind::RegExp(_) => K::Re,
                    Kind::Plain
                    | Kind::Global
                    | Kind::Map(_)
                    | Kind::Set(_)
                    | Kind::CollIter(_)
                    | Kind::Generator(_)
                    | Kind::Proxy(_)
                    | Kind::RawJson(_)
                    | Kind::WeakToken(_)
                    | Kind::WeakTarget(_)
                    | Kind::Headers(_)
                    | Kind::ArgMap(_)
                    | Kind::Symbol { .. } => K::Plain,
                    Kind::Promise(_) => K::Prom,
                    Kind::Wrapper(p) => K::Bytes(match p {
                        Value::Number(n) => format!("[Number: {}]", number_to_string(*n)),
                        Value::Str(s) => format!("[String: '{s}']"),
                        Value::Bool(b) => format!("[Boolean: {b}]"),
                        Value::BigInt(b) => format!("[BigInt: {b}n]"),
                        _ => "[Object]".into(),
                    }),
                    Kind::ArrayBuffer(b) if typed::is_detached(b) => {
                        K::Bytes("ArrayBuffer { (detached), [byteLength]: 0 }".into())
                    }
                    Kind::ArrayBuffer(b) => {
                        let shared = typed::bytes_is_shared(b);
                        let b = b.borrow();
                        let shown: Vec<String> =
                            b.iter().take(50).map(|x| format!("{x:02x}")).collect();
                        let more = if b.len() > 50 {
                            format!(
                                " ... {} more byte{}",
                                b.len() - 50,
                                if b.len() - 50 == 1 { "" } else { "s" }
                            )
                        } else {
                            String::new()
                        };
                        K::Bytes(format!(
                            "{} {{ [Uint8Contents]: <{}{more}>, [byteLength]: {} }}",
                            if shared {
                                "SharedArrayBuffer"
                            } else {
                                "ArrayBuffer"
                            },
                            shown.join(" "),
                            b.len()
                        ))
                    }
                    Kind::Typed(t) => {
                        let is_buffer = find_in_chain(o, "__isBuffer").is_some();
                        if is_buffer {
                            let vals = t.to_vec();
                            let shown: Vec<String> = vals
                                .iter()
                                .take(50)
                                .map(|x| format!("{:02x}", *x as u8))
                                .collect();
                            let more = if vals.len() > 50 {
                                format!(
                                    " ... {} more byte{}",
                                    vals.len() - 50,
                                    if vals.len() - 50 == 1 { "" } else { "s" }
                                )
                            } else {
                                String::new()
                            };
                            K::Bytes(format!(
                                "<Buffer{}{}{more}>",
                                if shown.is_empty() { "" } else { " " },
                                shown.join(" ")
                            ))
                        } else {
                            let items: Vec<String> = t
                                .to_values()
                                .iter()
                                .map(|v| match v {
                                    Value::BigInt(b) => format!("{b}n"),
                                    Value::Number(n) => number_to_string(*n),
                                    _ => String::new(),
                                })
                                .collect();
                            let name = t.ty.name();
                            K::Bytes(if items.is_empty() {
                                format!("{name}(0) []")
                            } else {
                                format!("{name}({}) [ {} ]", items.len(), items.join(", "))
                            })
                        }
                    }
                };
                // a cycle back into an array/object being printed is `[Circular *1]`
                let walks = matches!(kind, K::Arr(_) | K::Plain);
                if walks && !self.enter_walk(o) {
                    self.circular_target = Some(Rc::as_ptr(o) as usize);
                    return "[Circular *1]".into();
                }
                let array_proto_len = match &kind {
                    K::Arr(items) if Rc::ptr_eq(o, &self.array_proto) => Some(items.len()),
                    _ => None,
                };
                let text: String = match kind {
                    K::Arr(items) if items.is_empty() && !array_has_sparse_tail(o) => "[]".into(),
                    K::Arr(items) => {
                        // side-table elements (accessors, attribute elements, the tail) print from their entry
                        let side: BTreeMap<u32, Elem> = o
                            .sparse
                            .get()
                            .map(|s| s.borrow().elems.clone())
                            .unwrap_or_default();
                        let mut parts: Vec<String> = Vec::new();
                        let mut i = 0;
                        while i < items.len() {
                            if matches!(items[i], Value::Hole) && !side.contains_key(&(i as u32)) {
                                let n = items[i..]
                                    .iter()
                                    .enumerate()
                                    .take_while(|(j, v)| {
                                        matches!(v, Value::Hole)
                                            && !side.contains_key(&((i + j) as u32))
                                    })
                                    .count();
                                parts.push(format!(
                                    "<{n} empty item{}>",
                                    if n == 1 { "" } else { "s" }
                                ));
                                i += n;
                            } else if let (Value::Hole, Some(e)) =
                                (&items[i], side.get(&(i as u32)))
                            {
                                parts.push(self.array_entry_text(e));
                                i += 1;
                            } else {
                                parts.push(self.inspect(&items[i], false));
                                i += 1;
                            }
                        }
                        // the sparse tail: each gap between its present indices (and the end of `length`)
                        // is a run of empty items, so a huge length prints without being materialized
                        let tail: Vec<(u32, Elem)> = side
                            .range(items.len() as u32..)
                            .map(|(k, e)| (*k, e.clone()))
                            .collect();
                        let mut next = items.len() as f64;
                        let gap = |parts: &mut Vec<String>, n: f64| {
                            if n > 0.0 {
                                let n = n as u64;
                                parts.push(format!(
                                    "<{n} empty item{}>",
                                    if n == 1 { "" } else { "s" }
                                ));
                            }
                        };
                        for (k, e) in tail {
                            gap(&mut parts, k as f64 - next);
                            parts.push(self.array_entry_text(&e));
                            next = k as f64 + 1.0;
                        }
                        gap(&mut parts, array_length(o, items.len()) - next);
                        if parts.is_empty() {
                            "[]".into()
                        } else {
                            format!("[ {} ]", parts.join(", "))
                        }
                    }
                    K::Fun => match self.get(v, "name") {
                        Ok(Value::Str(n)) if !n.is_empty() => format!("[Function: {n}]"),
                        _ => "[Function (anonymous)]".into(),
                    },
                    K::Re => self.to_str(v).to_string(),
                    K::Bytes(text) => text,
                    K::Prom => match self.promise_state(v) {
                        None => "Promise { <pending> }".into(),
                        Some(Ok(x)) => format!("Promise {{ {} }}", self.inspect(&x, false)),
                        Some(Err(x)) => {
                            format!("Promise {{ <rejected> {} }}", self.inspect(&x, false))
                        }
                    },
                    K::Plain => {
                        let props: Vec<Prop> = o
                            .raw_props
                            .borrow()
                            .iter()
                            .filter(|p| p.enumerable)
                            .cloned()
                            .collect();
                        let (mut indexed, rest): (Vec<Prop>, Vec<Prop>) = props
                            .into_iter()
                            .partition(|p| array_index(&p.key).is_some());
                        indexed.sort_by_key(|p| array_index(&p.key));
                        indexed.extend(rest);
                        let props = indexed;
                        let head = match self.tagged_plain(o) {
                            Some(tag) => format!("Object [{tag}] "),
                            // a class instance shows its constructor name, as in Node (`Navigator {}`)
                            None => match class_instance_name(self, o) {
                                Some(name) => format!("{name} "),
                                None => String::new(),
                            },
                        };
                        if props.is_empty() {
                            format!("{head}{{}}")
                        } else {
                            let parts: Vec<String> = props
                                .iter()
                                .map(|p| match &p.slot {
                                    Slot::Data(val) => {
                                        format!("{}: {}", p.key, self.inspect(val, false))
                                    }
                                    Slot::Accessor { .. } => format!("{}: [Getter/Setter]", p.key),
                                    // non-enumerable, so filtered out above
                                    Slot::LazyProto { .. } => {
                                        unreachable!("placeholder is not enumerable")
                                    }
                                })
                                .collect();
                            format!("{head}{{ {} }}", parts.join(", "))
                        }
                    }
                };
                let text = match array_proto_len {
                    Some(n) => format!("Object({n}) {text}"),
                    None => text,
                };
                if walks {
                    self.leave_walk();
                }
                if self.circular_target == Some(Rc::as_ptr(o) as usize) {
                    self.circular_target = None;
                    return format!("<ref *1> {text}");
                }
                text
            }
            Value::Number(n) if *n == 0.0 && n.is_sign_negative() => "-0".into(),
            Value::BigInt(b) => format!("{b}n"),
            other => (*self.to_str(other)).to_string(),
        }
    }

    /// ToObject for an already-coercible value: an object stays, any primitive (a symbol too) is boxed.
    pub(crate) fn coerce_object(&mut self, v: &Value) -> Value {
        match v {
            Value::Object(_) if !is_symbol_object(v) => v.clone(),
            Value::Undefined | Value::Null => v.clone(),
            _ => Value::Object(self.box_primitive(v.clone())),
        }
    }

    /// SetIntegrityLevel / TestIntegrityLevel over a Proxy, run key by key through its traps (self-hosted in extras).
    pub(crate) fn proxy_integrity_helper(
        &mut self,
        name: &str,
        target: &Value,
        frozen: bool,
    ) -> R<Value> {
        let g = self.global.clone();
        let f = self.lookup(&g, name).unwrap_or(Value::Undefined);
        self.call(
            &f,
            &Value::Undefined,
            &[target.clone(), Value::Bool(frozen)],
        )
    }

    /// Own enumerable string keys (array indices first).
    /// `own_keys` that propagates what a Proxy `ownKeys` / `getOwnPropertyDescriptor` trap throws.
    /// The spec's `ToObject` precondition: `undefined`/`null` throw, anything else passes.
    pub(crate) fn require_object_coercible(&mut self, v: &Value) -> R<()> {
        match v {
            Value::Undefined | Value::Null => {
                self.throw_error("TypeError", "Cannot convert undefined or null to object")
            }
            _ => Ok(()),
        }
    }

    pub(crate) fn own_keys_checked(&mut self, v: &Value) -> R<Vec<Rc<str>>> {
        if let Value::Object(o) = v {
            if matches!(&*o.kind.borrow(), Kind::Proxy(_)) {
                let keys = self.proxy_own_keys(o, true)?.unwrap_or_default();
                return Ok(keys
                    .into_iter()
                    .filter_map(|k| match k {
                        Value::Str(s) => Some(s.into_rc()),
                        _ => None,
                    })
                    .collect());
            }
        }
        Ok(self.own_keys(v))
    }

    pub(crate) fn own_keys(&mut self, v: &Value) -> Vec<Rc<str>> {
        match v {
            Value::Object(o) => {
                if matches!(&*o.kind.borrow(), Kind::Global) {
                    // a context's global: its enumerable names are the sandbox's
                    if let Some(sb) = vm::sandbox_of(o) {
                        return self.own_keys(&Value::Object(sb));
                    }
                    return self.global_own_names(true);
                }
                if matches!(&*o.kind.borrow(), Kind::Proxy(_)) {
                    return match self.proxy_own_keys(o, true) {
                        Ok(Some(keys)) => keys
                            .into_iter()
                            .filter_map(|k| match k {
                                Value::Str(s) => Some(s.into_rc()),
                                _ => None,
                            })
                            .collect(),
                        _ => Vec::new(),
                    };
                }
                let mut keys: Vec<Rc<str>> = Vec::new();
                if let Kind::Array(items) = &*o.kind.borrow() {
                    let mut idx: Vec<u32> = (0..items.len())
                        .filter(|&i| !matches!(items[i], Value::Hole))
                        .map(|i| i as u32)
                        .collect();
                    // side-table entries (the sparse tail, accessors, attribute elements) merge in index order
                    if let Some(s) = o.sparse.get() {
                        let s = s.borrow();
                        if !s.elems.is_empty() {
                            idx.extend(
                                s.elems
                                    .iter()
                                    .filter(|(_, e)| e.enumerable)
                                    .map(|(k, _)| *k),
                            );
                            idx.sort_unstable();
                        }
                    }
                    keys.extend(idx.into_iter().map(|k| Rc::from(k.to_string())));
                }
                if let Kind::Typed(t) = &*o.kind.borrow() {
                    keys.extend((0..t.cur_len()).map(|i| Rc::from(i.to_string())));
                }
                if let Kind::Wrapper(Value::Str(s)) = &*o.kind.borrow() {
                    keys.extend((0..builtins::str_len(s)).map(|i| Rc::from(i.to_string())));
                }
                let mut own: Vec<Rc<str>> = o
                    .raw_props
                    .borrow()
                    .iter()
                    .filter(|p| p.enumerable && !p.key.starts_with("@@sym:"))
                    .map(|p| p.key.clone())
                    .collect();
                // a function's `length` / `name` are created first, even when a script made them real later
                if matches!(&*o.kind.borrow(), Kind::Closure { .. }) {
                    own.sort_by_key(|k| match &**k {
                        "length" => 0,
                        "name" => 1,
                        _ => 2,
                    });
                }
                keys.extend(order_keys(own));
                keys
            }
            Value::Str(s) => (0..builtins::str_len(s))
                .map(|i| Rc::from(i.to_string()))
                .collect(),
            _ => Vec::new(),
        }
    }

    /// Own enumerable symbol-keyed properties (raw `@@sym:<id>` keys) in insertion order: the symbol
    /// half of CopyDataProperties, which `own_keys` hides. Copy sites run it after `own_keys`.
    // ponytail: proxy symbol keys skipped (proxy_own_keys is string-only); add when a package needs them.
    pub(crate) fn own_enumerable_symbol_keys(&self, v: &Value) -> Vec<Rc<str>> {
        let Value::Object(o) = v else {
            return Vec::new();
        };
        o.raw_props
            .borrow()
            .iter()
            .filter(|p| {
                p.enumerable
                    && p.key
                        .strip_prefix("@@sym:")
                        .is_some_and(|id| id.parse::<u64>().is_ok())
            })
            .map(|p| p.key.clone())
            .collect()
    }

    pub(crate) fn throw_error<T>(&mut self, class: &str, message: &str) -> R<T> {
        // building the error runs the prelude's constructor, which can throw again (a user-replaced global it
        // calls into): past a few nested builds the error is a plain string, not another recursion
        if self.error_nest >= MAX_ERROR_NEST {
            return Err(Ctl::Throw(Value::str(&format!("{class}: {message}"))));
        }
        let ctor = self
            .lookup(&self.global.clone(), class)
            .unwrap_or(Value::Undefined);
        // the error constructor must be callable even at the depth limit, and on a stack that is out of room:
        // building it goes through `call_as`, whose stack guard would throw again and recurse until the real end.
        // `construct` returns (never `?`), so both values are restored on every path; nested calls save and restore too.
        let depth = std::mem::replace(&mut self.depth, 0);
        let stack_limit = std::mem::replace(&mut self.stack_limit, 0);
        self.error_nest += 1;
        let built = self.construct(&ctor, &[Value::str(message)]);
        self.error_nest -= 1;
        self.depth = depth;
        self.stack_limit = stack_limit;
        match built {
            Ok(err) => Err(Ctl::Throw(err)),
            Err(e) => Err(e),
        }
    }

    // ----- property access -----

    pub fn get(&mut self, target: &Value, key: &str) -> R<Value> {
        if key.starts_with("@@priv:") {
            return self.private_get(target, key);
        }
        let holder: Obj;
        let start: &ObjData = match target {
            Value::Undefined | Value::Hole | Value::Null => {
                let what = if matches!(target, Value::Null) {
                    "null"
                } else {
                    "undefined"
                };
                return self.throw_error(
                    "TypeError",
                    &format!("Cannot read properties of {what} (reading '{key}')"),
                );
            }
            Value::Str(s) => {
                if key == "length" {
                    return Ok(Value::Number(s.len16() as f64));
                }
                if let Some(i) = array_index(key) {
                    return Ok(s.unit_at(i).map_or(Value::Undefined, |u| {
                        Value::Str(builtins::units_str(&[u]).into())
                    }));
                }
                holder = self.string_proto.clone();
                &holder
            }
            Value::Number(_) => {
                holder = self.number_proto.clone();
                &holder
            }
            Value::Bool(_) => {
                holder = self.bool_proto.clone();
                &holder
            }
            Value::BigInt(_) => {
                holder = self
                    .rt
                    .bigint_proto
                    .clone()
                    .unwrap_or_else(|| self.object_proto.clone());
                &holder
            }
            Value::Object(o) => {
                // One kind inspection picks the special case; the borrow is dropped before any
                // JS (proxy traps, global lookups) runs.
                let fast = match &*o.kind.borrow() {
                    Kind::Global => Fast::Global,
                    Kind::Proxy(_) => Fast::Proxy,
                    Kind::Array(items) => {
                        if key == "length" {
                            Fast::Hit(Value::Number(array_length(o, items.len())))
                        } else {
                            array_index(key).map_or(Fast::Chain, |i| {
                                match array_elem(o, items, i) {
                                    Some(v) => Fast::Hit(v),
                                    None => Fast::Chain,
                                }
                            })
                        }
                    }
                    Kind::Wrapper(Value::Str(s)) => {
                        if key == "length" {
                            Fast::Hit(Value::Number(s.len16() as f64))
                        } else {
                            array_index(key)
                                .and_then(|i| s.unit_at(i))
                                .map_or(Fast::Chain, |u| {
                                    Fast::Hit(Value::Str(builtins::units_str(&[u]).into()))
                                })
                        }
                    }
                    Kind::Symbol { .. } => Fast::Symbol,
                    Kind::Typed(t) => match key {
                        "length" => Fast::Hit(Value::Number(t.cur_len() as f64)),
                        "byteLength" => {
                            Fast::Hit(Value::Number((t.cur_len() * t.ty.size()) as f64))
                        }
                        "byteOffset" => Fast::Hit(Value::Number(t.cur_off() as f64)),
                        "buffer" => Fast::Hit(Value::Object(t.abuf.clone())),
                        _ => match t.key(key) {
                            TypedKey::Index(i) => {
                                Fast::Hit(t.get_value(i).unwrap_or(Value::Undefined))
                            }
                            TypedKey::Invalid => Fast::Hit(Value::Undefined),
                            TypedKey::Ordinary => Fast::Chain,
                        },
                    },
                    Kind::ArrayBuffer(b) if key == "byteLength" && find_own(o, key).is_none() => {
                        Fast::Hit(Value::Number(b.borrow().len() as f64))
                    }
                    Kind::Closure { def, .. }
                        if (key == "name" || key == "length")
                            && find_own(o, key).is_none()
                            && !o.synth_gone(key) =>
                    {
                        Fast::Hit(closure_name_or_length(def, key))
                    }
                    _ => Fast::Chain,
                };
                match fast {
                    Fast::Hit(v) => return Ok(v),
                    Fast::Global => {
                        // the sandbox wins over a realm builtin of the same name, as in Node
                        if let Some(sb) = vm::sandbox_of(o) {
                            if find_in_chain(&sb, key).is_some() {
                                return self.get(&Value::Object(sb), key);
                            }
                        }
                        // a top-level `let` is no property of the global object: it shows what it shadowed, if anything
                        let (lexical, shadowed) = {
                            let vars = self.global.vars.borrow();
                            match vars.get(key) {
                                Some(b) if b.origin == Origin::Lexical => {
                                    (true, vars.shadowed(key).map(|s| s.value.clone()))
                                }
                                _ => (false, None),
                            }
                        };
                        if let Some(v) = shadowed {
                            return Ok(v);
                        }
                        if !lexical {
                            if let Some(v) = self.lookup(&self.global.clone(), key) {
                                return Ok(v);
                            }
                        }
                    }
                    Fast::Proxy => {
                        if let Some(v) = self.proxy_get(o, key, target)? {
                            return Ok(v);
                        }
                    }
                    Fast::Chain => {}
                    Fast::Symbol => {
                        let sym = self.lookup(&self.global.clone(), "Symbol");
                        if let Some(sym) = sym {
                            if let Value::Object(p) = self.get(&sym, "prototype")? {
                                holder = p;
                                return self.get_from(&holder, key, target);
                            }
                        }
                    }
                }
                o
            }
        };
        match read_in_chain(start, key) {
            None => Ok(Value::Undefined),
            Some(Read::Data(v)) => Ok(v),
            Some(Read::Getter(g)) => self.call(&g, target, &[]),
            Some(Read::NoGetter) => Ok(Value::Undefined),
            Some(Read::Proxy(p)) => {
                Ok(self.proxy_get(&p, key, target)?.unwrap_or(Value::Undefined))
            }
        }
    }

    /// `[[Get]]` of `key` starting at `start` with `target` as the receiver.
    fn get_from(&mut self, start: &Obj, key: &str, target: &Value) -> R<Value> {
        match read_in_chain(start, key) {
            None => Ok(Value::Undefined),
            Some(Read::Data(v)) => Ok(v),
            Some(Read::Getter(g)) => self.call(&g, target, &[]),
            Some(Read::NoGetter) => Ok(Value::Undefined),
            Some(Read::Proxy(p)) => {
                Ok(self.proxy_get(&p, key, target)?.unwrap_or(Value::Undefined))
            }
        }
    }

    /// `[[Set]]` in sloppy mode: a refused write is silently ignored. Natives, the host and the preludes use this.
    pub fn set(&mut self, target: &Value, key: &str, value: Value) -> R<()> {
        self.set_impl(target, key, value, false)
    }

    /// `[[Set]]` of `key`. `strict` is the lexical strictness of the writing code: only then does a refused
    /// write throw (see `strict.rs`).
    /// An array element held in the side table, as `util.inspect` shows it without running the getter.
    fn array_entry_text(&mut self, e: &Elem) -> String {
        match &e.slot {
            Slot::Data(v) => self.inspect(v, false),
            Slot::Accessor { get, set } => match (get.is_some(), set.is_some()) {
                (true, true) => "[Getter/Setter]".into(),
                (true, false) => "[Getter]".into(),
                (false, true) => "[Setter]".into(),
                (false, false) => "undefined".into(),
            },
            Slot::LazyProto { .. } => "undefined".into(),
        }
    }

    /// `o[i] = value` for element `i` held in exotic array `o`'s side table `e`: an accessor runs its setter, a
    /// data element takes the value unless it is read-only (frozen or non-writable).
    fn set_array_entry(&mut self, o: &Obj, i: usize, e: Elem, value: Value, strict: bool) -> R<()> {
        let key = i.to_string();
        match e.slot {
            Slot::Accessor {
                set: Some(setter), ..
            } => {
                self.call(&setter, &Value::Object(o.clone()), &[value])?;
                Ok(())
            }
            Slot::Accessor { set: None, .. } => {
                self.refuse_write(strict, o, &key, Refusal::GetterOnly)
            }
            _ if o.frozen.get() || !e.writable => {
                self.refuse_write(strict, o, &key, Refusal::ReadOnly)
            }
            _ => {
                if let Some(s) = o.sparse.get() {
                    if let Some(entry) = s.borrow_mut().elems.get_mut(&(i as u32)) {
                        entry.slot = Slot::Data(value);
                    }
                }
                Ok(())
            }
        }
    }

    /// Whether `Object.prototype` carries an array-index key (a setter or value there is reached by an absent
    /// element write). Rescanned only when its property count changes.
    fn object_proto_has_index(&self) -> bool {
        let props = self.object_proto.raw_props.borrow();
        let (n, has) = self.op_index_cache.get();
        if n == props.len() {
            return has;
        }
        let has = props.iter().any(|p| array_index(&p.key).is_some());
        self.op_index_cache.set((props.len(), has));
        has
    }

    pub(crate) fn set_impl(
        &mut self,
        target: &Value,
        key: &str,
        value: Value,
        strict: bool,
    ) -> R<()> {
        if key.starts_with("@@priv:") {
            return self.private_set(target, key, value);
        }
        let Value::Object(o) = target else {
            if matches!(target, Value::Undefined | Value::Null) {
                return self.throw_error(
                    "TypeError",
                    &format!(
                        "Cannot set properties of {} (setting '{key}')",
                        if matches!(target, Value::Null) {
                            "null"
                        } else {
                            "undefined"
                        }
                    ),
                );
            }
            // OrdinarySet from the primitive's prototype: a setter or a Proxy on the chain answers, with the primitive as receiver
            let own_str_key = matches!(target, Value::Str(s) if key == "length" || array_index(key).is_some_and(|i| i < s.len16()));
            if !own_str_key {
                let holder = match target {
                    Value::Str(_) => Some(self.string_proto.clone()),
                    Value::Number(_) => Some(self.number_proto.clone()),
                    Value::Bool(_) => Some(self.bool_proto.clone()),
                    Value::BigInt(_) => self.rt.bigint_proto.clone(),
                    _ => None,
                };
                if let Some(h) = holder {
                    let intr = reflect::intrinsics(self);
                    if reflect::set(self, &h, key, value, target, &intr)? {
                        return Ok(());
                    }
                    return self.refuse_primitive_write(strict, target, key);
                }
            }
            return self.refuse_primitive_write(strict, target, key);
        };
        if is_symbol_object(target) {
            // OrdinarySet from this realm's Symbol.prototype, with the symbol as receiver
            let global = self.global.clone();
            if let Some(sym) = self.lookup(&global, "Symbol") {
                if let Value::Object(h) = self.get(&sym, "prototype")? {
                    let intr = reflect::intrinsics(self);
                    if reflect::set(self, &h, key, value, target, &intr)? {
                        return Ok(());
                    }
                }
            }
            return self.refuse_primitive_write(strict, target, key);
        }
        if self.proxy_set(o, key, &value, target, strict)? {
            return Ok(());
        }
        // a String object's indices and `length` are read-only: the write is refused before any define
        let string_fixed = matches!(&*o.kind.borrow(), Kind::Wrapper(Value::Str(s))
            if key == "length" || array_index(key).is_some_and(|i| i < s.len16()));
        if string_fixed {
            return self.refuse_write(strict, o, key, Refusal::ReadOnly);
        }
        if o.args_mapped.get() {
            o.args_write(key, &value);
        }
        if matches!(&*o.kind.borrow(), Kind::Global) {
            // a context's global object: the write is a write of its sandbox, which holds the context's vars
            if let Some(sb) = vm::sandbox_of(o) {
                return self.set_impl(&Value::Object(sb), key, value, strict);
            }
            // a getter-only accessor global refuses the write here too, with the writer's strictness
            if self.global_refuses_writes(key) {
                return self.refuse_write(strict, o, key, Refusal::GetterOnly);
            }
            // the read-only properties `undefined`, `NaN` and `Infinity`: the writer's strictness decides
            if matches!(key, "undefined" | "NaN" | "Infinity")
                && self
                    .global
                    .vars
                    .borrow()
                    .get(key)
                    .is_some_and(|b| !b.mutable && b.origin != Origin::Lexical)
            {
                return self.refuse_readonly_global(key, strict);
            }
            // a property write on the global object, not an identifier: never a ReferenceError
            return self.assign_var(&self.global.clone(), key, value, false);
        }
        // a frozen object is not extensible, and its own properties are non-writable (checked below);
        // accessors survive a freeze, so the setter lookup still runs
        let frozen = o.frozen.get();
        // fast path: an own writable data property of an ordinary object takes the write (no accessor, prototype
        // holder, proxy or typed array can intervene once the receiver itself owns the data property)
        if !frozen && self.native_errors.is_empty() && matches!(&*o.kind.borrow(), Kind::Plain) {
            if let Some(i) = o.position(key) {
                let old = {
                    let mut props = o.raw_props.borrow_mut();
                    let p = &mut props[i];
                    if p.writable && matches!(p.slot, Slot::Data(_)) {
                        Some(std::mem::replace(&mut p.slot, Slot::Data(value.clone())))
                    } else {
                        None
                    }
                };
                if old.is_some() {
                    return Ok(());
                }
            }
        }
        let not_ext = frozen || o.ext.get() != 0;
        // fast path: an existing dense data element takes the write. A non-hole dense slot never has a side-table
        // entry, and only a frozen array refuses writing one, so this is the whole check for an ordinary array.
        if !frozen {
            if let Some(i) = array_index(key) {
                if let Kind::Array(items) = &mut *o.kind.borrow_mut() {
                    if let Some(slot) = items.get_mut(i).filter(|s| !matches!(s, Value::Hole)) {
                        *slot = value.clone();
                        return Ok(());
                    }
                }
            }
        }
        // an element held in the side table (an accessor, or a non-default attribute) takes the write itself
        if let Some(i) = array_index(key).filter(|_| o.is_exotic()) {
            let entry = match &*o.kind.borrow() {
                Kind::Array(items) => array_entry(o, items, i),
                _ => None,
            };
            if let Some(e) = entry {
                return self.set_array_entry(o, i, e, value, strict);
            }
        }
        // an absent element of an array whose prototype is a Proxy: the write reaches the proxy's `set` trap
        if let Some(i) = array_index(key) {
            let proxy_proto = o
                .proto
                .borrow()
                .clone()
                .filter(|p| matches!(&*p.kind.borrow(), Kind::Proxy(_)));
            if let Some(p) = proxy_proto {
                let absent = matches!(&*o.kind.borrow(), Kind::Array(items) if array_elem(o, items, i).is_none());
                if absent {
                    self.proxy_set_chain(&p, key, &value, target, strict)?;
                    return Ok(());
                }
            }
        }
        // an absent element of an array with a non-standard prototype: a typed array up the chain owns every canonical
        // numeric key, so an index outside it is dropped (TypedArray [[Set]] returns true without defining)
        if let Some(i) = array_index(key) {
            let nonstd = o
                .proto
                .borrow()
                .as_ref()
                .is_some_and(|p| !Rc::ptr_eq(p, &self.array_proto));
            if nonstd
                && matches!(&*o.kind.borrow(), Kind::Array(items) if array_elem(o, items, i).is_none())
            {
                let mut cur = o.proto.borrow().clone();
                while let Some(c) = cur {
                    if let Some(valid) = crate::typed::typed_own_key(&c, key) {
                        if !valid {
                            return Ok(());
                        }
                        break;
                    }
                    cur = c.proto.borrow().clone();
                }
            }
        }
        // ArraySetLength: the new length is `ToNumber`'d first (valueOf runs once, abrupt completions propagate)
        let value = if key == "length"
            && !matches!(value, Value::Number(_))
            && matches!(&*o.kind.borrow(), Kind::Array(_))
        {
            // ToUint32 then ToNumber: the value's conversion runs twice (and may make `length` read-only)
            self.tonum(&value)?;
            Value::Number(self.tonum(&value)?)
        } else {
            value
        };
        let len_ro = o.len_ro.get();
        // an absent element of an array whose `Array.prototype` holds an index accessor / read-only value: OrdinarySet
        // reaches that holder (a setter runs instead of the array gaining the element)
        if let Some(_i) = array_index(key).filter(|_i| {
            (array_has_elems(&self.array_proto) || self.object_proto_has_index())
                && matches!(&*o.kind.borrow(), Kind::Array(items) if array_elem(o, items, *_i).is_none())
        }) {
            match find_in_chain(o, key) {
                Some(Slot::Accessor { set, .. }) => {
                    let Some(s) = set else {
                        return self.refuse_write(strict, o, key, Refusal::GetterOnly);
                    };
                    self.call(&s, target, &[value])?;
                    return Ok(());
                }
                Some(Slot::Data(_)) => {
                    let mut cur = o.proto.borrow().clone();
                    while let Some(c) = cur {
                        if let Some(w) = c.position(key).map(|i| c.raw_props.borrow()[i].writable) {
                            if !w {
                                return self.refuse_write(strict, o, key, Refusal::ReadOnly);
                            }
                            break;
                        }
                        cur = c.proto.borrow().clone();
                    }
                }
                _ => {}
            }
        }
        // set when a new array length is not a uint32 (a RangeError below)
        let mut bad_len = false;
        let refused = {
            let mut kind = o.kind.borrow_mut();
            match &mut *kind {
                Kind::Array(items) => {
                    let dense = items.len();
                    if let Some(i) = array_index(key) {
                        let exists = array_elem(o, items, i).is_some();
                        if frozen && exists {
                            Some((key.to_string(), Refusal::ReadOnly))
                        } else if len_ro && i as f64 >= array_length(o, dense) {
                            Some(("length".to_string(), Refusal::ReadOnly))
                        } else if not_ext && !exists {
                            Some((key.to_string(), Refusal::NotExtensible))
                        } else if i < dense {
                            items[i] = value.clone();
                            return Ok(());
                        } else if o.is_exotic() || i >= MAX_DENSE_ARRAY_LEN {
                            // past the dense slots: a sparse entry, so no slots are allocated for the gap
                            if !o.is_exotic() {
                                set_exotic_len(o, dense as u32);
                            }
                            set_sparse_elem(o, i as u32, value.clone());
                            return Ok(());
                        } else {
                            let cap = items.capacity();
                            items.resize(i + 1, Value::Hole);
                            grow_slots(o, std::mem::size_of::<Value>(), cap, items.capacity());
                            items[i] = value.clone();
                            return Ok(());
                        }
                    } else if key == "length" {
                        if len_ro || frozen {
                            Some(("length".to_string(), Refusal::ReadOnly))
                        } else {
                            let n = match value {
                                Value::Number(n) => n,
                                _ => 0.0,
                            };
                            // ToUint32(n) must equal n (ArraySetLength), else RangeError
                            if n.fract() != 0.0 || !(0.0..=4294967295.0).contains(&n) {
                                bad_len = true;
                                None
                            } else {
                                let n = n as usize;
                                // a non-configurable element at or past `n` stops the truncation just above it
                                let pinned = o.sparse.get().and_then(|s| {
                                    s.borrow()
                                        .elems
                                        .range(n as u32..)
                                        .rev()
                                        .find(|(_, e)| !e.configurable)
                                        .map(|(k, _)| *k)
                                });
                                if let Some(k) = pinned {
                                    set_exotic_len(o, k + 1);
                                    items.truncate(k as usize + 1);
                                    Some((k.to_string(), Refusal::NotDeletable))
                                } else {
                                    if n < dense {
                                        items.truncate(n);
                                    }
                                    if o.is_exotic() || n >= MAX_DENSE_ARRAY_LEN {
                                        set_exotic_len(o, n as u32);
                                        return Ok(());
                                    }
                                    let cap = items.capacity();
                                    items.resize(n, Value::Hole);
                                    grow_slots(
                                        o,
                                        std::mem::size_of::<Value>(),
                                        cap,
                                        items.capacity(),
                                    );
                                    return Ok(());
                                }
                            }
                        }
                    } else {
                        None
                    }
                }
                _ => None,
            }
        };
        if let Some((k, why)) = refused {
            return self.refuse_write(strict, o, &k, why);
        }
        if bad_len {
            return self.throw_error("RangeError", "Invalid array length");
        }
        let typed = match &*o.kind.borrow() {
            Kind::Typed(t) => Some(t.clone()),
            _ => None,
        };
        if let Some(t) = typed {
            if !matches!(t.key(key), TypedKey::Ordinary) && crate::typed::is_immutable(&t.data) {
                return self.refuse_write(strict, o, key, Refusal::ReadOnly);
            }
            match t.key(key) {
                TypedKey::Index(i) => {
                    t.set_value(self, i, &value)?;
                    return Ok(());
                }
                // a non-element numeric key: the conversion still runs, the store is dropped (out of range)
                TypedKey::Invalid => {
                    // (an integer key past the end is re-checked after the conversion: it may have grown the buffer)
                    t.set_value(self, array_index(key).unwrap_or(usize::MAX), &value)?;
                    return Ok(());
                }
                TypedKey::Ordinary => {}
            }
        }
        if is_legacy_fn_key(o, key) {
            return self.refuse_write(strict, o, key, Refusal::ReadOnly);
        }
        // a typed array further up the chain owns every canonical numeric key: no prototype setter is reached, an
        // invalid index drops the write, a valid one is a data property the receiver then defines
        let mut typed_holder = false;
        {
            let mut cur = o.proto.borrow().clone();
            while let Some(c) = cur {
                if let Some(valid) = crate::typed::typed_own_key(&c, key) {
                    if matches!(&*c.kind.borrow(), Kind::Typed(t) if crate::typed::is_immutable(&t.data))
                    {
                        return self.refuse_write(strict, o, key, Refusal::ReadOnly);
                    }
                    if !valid {
                        return Ok(());
                    }
                    typed_holder = true;
                    break;
                }
                cur = c.proto.borrow().clone();
            }
        }
        // a proxy further up the prototype chain, before any holder of `key`, takes the write
        if let Some(p) = proxy_before_holder(o, key) {
            return self.proxy_set_chain(&p, key, &value, target, strict);
        }
        match find_in_chain(o, key).filter(|_| !typed_holder) {
            Some(Slot::Accessor { set, .. }) => {
                let Some(s) = set else {
                    return self.refuse_write(strict, o, key, Refusal::GetterOnly);
                };
                self.call(&s, target, &[value])?;
                return Ok(());
            }
            Some(Slot::LazyProto { .. }) => unreachable!("`find_own` forces the key"),
            Some(Slot::Data(_)) => {
                // an inherited or own read-only data property refuses the write
                let mut cur = Some(o.clone());
                while let Some(c) = cur {
                    if let Some(w) = c.position(key).map(|i| c.raw_props.borrow()[i].writable) {
                        if !w {
                            return self.refuse_write(strict, o, key, Refusal::ReadOnly);
                        }
                        break;
                    }
                    cur = c.proto.borrow().clone();
                }
            }
            None => {}
        }
        if not_ext && find_own(o, key).is_none() {
            return self.refuse_write(strict, o, key, Refusal::NotExtensible);
        }
        if let Some(id) = crate::host::native_error_target(self, o, key) {
            if let Some(json) = crate::host::plain_json(self, &value) {
                crate::host::native_error_write(id, key, Some(&json));
            }
        }
        put(o, key, value);
        Ok(())
    }

    // ----- calls -----

    /// The text of a "not a function" error for `v`: its `typeof`, then the constructor name and
    /// a short preview when they add something, e.g. `object is not a function (constructor Foo)`.
    pub(crate) fn not_callable_message(&mut self, v: &Value) -> String {
        let kind = match v {
            Value::Undefined | Value::Hole => "undefined",
            Value::Null => "object",
            Value::Bool(_) => "boolean",
            Value::Number(_) => "number",
            Value::Str(_) => "string",
            Value::BigInt(_) => "bigint",
            Value::Object(o) if matches!(&*o.kind.borrow(), Kind::Symbol { .. }) => "symbol",
            Value::Object(_) => "object",
        };
        let mut detail = Vec::new();
        if let Value::Object(o) = v {
            if let Some(Slot::Data(Value::Object(c))) = find_in_chain(o, "constructor") {
                if let Some((Slot::Data(Value::Str(name)), _)) = find_own(&c, "name") {
                    if !name.is_empty() {
                        detail.push(format!("constructor {name}"));
                    }
                }
            }
        }
        let shown = self.inspect(v, false);
        let shown = if shown.chars().count() > 60 {
            format!("{}...", shown.chars().take(60).collect::<String>())
        } else {
            shown
        };
        if shown != kind {
            detail.push(format!("value {shown}"));
        }
        if detail.is_empty() {
            format!("{kind} is not a function")
        } else {
            format!("{kind} is not a function ({})", detail.join(", "))
        }
    }

    pub fn call(&mut self, f: &Value, this: &Value, args: &[Value]) -> R<Value> {
        self.call_as(f, this, args, false)
    }

    /// Every call sets `rt.constructing` for its own callee: `constructing` is true only for the native
    /// constructor `construct_with` enters, so a native that calls back into JS never leaks the mark into it.
    fn call_as(&mut self, f: &Value, this: &Value, args: &[Value], constructing: bool) -> R<Value> {
        self.rt.constructing = constructing;
        let Value::Object(fo) = f else {
            let msg = self.not_callable_message(f);
            return self.throw_error("TypeError", &msg);
        };
        enum Callee {
            Native(NativeFn),
            Closure(Rc<FuncDef>, Rc<Scope>),
            Class(Rc<str>),
        }
        if matches!(&*fo.kind.borrow(), Kind::Proxy(_)) {
            return self.proxy_call(fo, this, args);
        }
        // a function of another context realm runs on that realm's Interp (its own hints, intrinsics and errors)
        let tag = fo.realm_tag.get();
        if tag != 0 && tag != self.own_tag() && matches!(&*fo.kind.borrow(), Kind::Closure { .. }) {
            if let Some(r) = vm::on_realm(self, tag, |sub| sub.call_as(f, this, args, constructing))
            {
                return r;
            }
        }
        let callee = match &*fo.kind.borrow() {
            Kind::Native(n) => Callee::Native(n.clone()),
            Kind::Closure { def, .. } if def.class.is_some() => {
                Callee::Class(def.name.clone().unwrap_or_else(|| "".into()))
            }
            Kind::Closure { def, scope } => Callee::Closure(def.clone(), scope.clone()),
            _ => {
                let msg = self.not_callable_message(f);
                return self.throw_error("TypeError", &msg);
            }
        };
        if self.too_deep() {
            return self.throw_error("RangeError", "Maximum call stack size exceeded");
        }
        self.check_deadline()?;
        self.depth += 1;
        let result = match callee {
            Callee::Native(n) => {
                // natives on a wrapper object's prototype chain see the wrapped primitive
                let prim = match this {
                    Value::Object(o) if !fo.raw_this.get() => match &*o.kind.borrow() {
                        Kind::Wrapper(p) => Some(p.clone()),
                        _ => None,
                    },
                    _ => None,
                };
                n(self, prim.as_ref().unwrap_or(this), args)
            }
            Callee::Closure(def, scope) => {
                let mark = self.frame_mark();
                self.call_frames
                    .push((def.clone(), constructing, Some(fo.clone())));
                let r = self.call_closure(f, &def, &scope, this, args);
                self.frame_truncate(mark);
                r
            }
            Callee::Class(n) => self.throw_error(
                "TypeError",
                &format!("Class constructor {n} cannot be invoked without 'new'"),
            ),
        };
        self.depth -= 1;
        result
    }

    fn call_closure(
        &mut self,
        f: &Value,
        def: &Rc<FuncDef>,
        scope: &Rc<Scope>,
        this: &Value,
        args: &[Value],
    ) -> R<Value> {
        if def.is_gen {
            return self.make_generator(f, def, scope, this, args);
        }
        if def.is_async {
            return self.call_async(f, def, scope, this, args);
        }
        self.call_closure_sync(f, def, scope, this, args)
    }

    pub(crate) fn call_closure_sync(
        &mut self,
        f: &Value,
        def: &Rc<FuncDef>,
        scope: &Rc<Scope>,
        this: &Value,
        args: &[Value],
    ) -> R<Value> {
        // the body's spans belong to the script it was parsed from, which may be another realm's
        let caller_run = std::mem::replace(&mut self.run_id, def.src.0);
        let r = self.call_closure_body(f, def, scope, this, args);
        self.run_id = caller_run;
        r
    }

    fn call_closure_body(
        &mut self,
        f: &Value,
        def: &Rc<FuncDef>,
        scope: &Rc<Scope>,
        this: &Value,
        args: &[Value],
    ) -> R<Value> {
        let new_target = self.rt.pending_nt.take();
        // the compiler reads the body
        self.ensure_body(def)?;
        if self.compile_mode != compile::CompileMode::Off {
            if let Some(r) = self.try_compiled(f, def, scope, this, args, &new_target) {
                return r;
            }
        }
        self.call_closure_ast(f, def, scope, this, args, new_target)
    }

    /// The AST body of a call: the path of every function that is not (or not yet) compiled.
    fn call_closure_ast(
        &mut self,
        f: &Value,
        def: &Rc<FuncDef>,
        scope: &Rc<Scope>,
        this: &Value,
        args: &[Value],
        new_target: Option<Value>,
    ) -> R<Value> {
        let frame = self.bind_frame(f, def, scope, this, args, new_target)?;
        let r = self.run_body(def, &frame);
        // a derived constructor leaves its final `this` binding (super() may have replaced it) for `init_instance`
        if def
            .class
            .as_ref()
            .is_some_and(|c| c.derived && c.explicit_ctor)
        {
            self.rt.ctor_this = Some(self.this_of(&frame));
        }
        r
    }

    /// FunctionDeclarationInstantiation (`this`, self name, `arguments`, params and defaults): the call's frame.
    pub(crate) fn bind_frame(
        &mut self,
        f: &Value,
        def: &Rc<FuncDef>,
        scope: &Rc<Scope>,
        this: &Value,
        args: &[Value],
        new_target: Option<Value>,
    ) -> R<Rc<Scope>> {
        let frame = Scope::new(Some(scope.clone()));
        frame
            .kind
            .set(if def.arrow { SK_VAR } else { SK_VAR | SK_FUNC });
        // the parameters are the bulk of a frame's bindings: size the list once and seed the filter
        frame.mask.set(def.param_mask);
        let n = def.params.len() + def.hoisted.len();
        if n > 0 {
            frame.vars.borrow_mut().list.reserve(n);
        }
        if def.strict {
            frame.strict.set(true);
        }
        if def.uses_new_target {
            frame.declare("%newtarget", new_target.unwrap_or(Value::Undefined), false);
        }
        if !def.arrow {
            let this = if frame.strict.get() {
                this.clone()
            } else {
                match this {
                    Value::Undefined | Value::Null => self.sloppy_this_global(),
                    // a sloppy function sees a primitive `this` as its wrapper object
                    Value::Str(_) | Value::Number(_) | Value::Bool(_) | Value::BigInt(_)
                        if def.uses_this =>
                    {
                        Value::Object(self.box_primitive(this.clone()))
                    }
                    Value::Object(_) if def.uses_this && is_symbol_object(this) => {
                        Value::Object(self.box_primitive(this.clone()))
                    }
                    _ => this.clone(),
                }
            };
            // a derived constructor's `this` is uninitialised (a ReferenceError to read) until `super()` returns; the
            // pre-allocated object waits in `%thisobj`
            if def
                .class
                .as_ref()
                .is_some_and(|c| c.derived && c.explicit_ctor)
            {
                frame.declare("%thisobj", this, false);
                frame.set_this(Value::Hole);
            } else if def.uses_this {
                frame.set_this(this);
            }
            if let Some(name) = def.name.as_ref().filter(|_| def.bind_self) {
                frame.declare_with(name.clone(), f.clone(), false, Origin::SelfName);
            }
            if def.class.as_ref().is_some_and(|c| c.parent.is_some()) {
                frame.declare("%superctor", Value::Bool(true), false);
            }
            if def.uses_arguments {
                let strict = def.strict || frame.strict.get();
                // an unmapped arguments object (strict, or a non-simple parameter list) has the poisoned `callee`
                let simple = def
                    .param_names
                    .iter()
                    .all(|n| matches!(n, Some(n) if &**n != "arguments"))
                    && def.params.len() == def.param_names.len();
                let made = self.make_arguments(args, f, strict || !simple)?;
                // a sloppy function with a simple parameter list: indices alias the parameters
                if !strict
                    && def
                        .param_names
                        .iter()
                        .all(|n| matches!(n, Some(n) if &**n != "arguments"))
                    && def.params.len() == def.param_names.len()
                {
                    if let Value::Object(o) = &made {
                        let mut names: Vec<Option<Rc<str>>> =
                            vec![None; def.params.len().min(args.len())];
                        let mut seen: Vec<&Rc<str>> = Vec::new();
                        // a duplicated name aliases only its last position
                        for (i, n) in def.param_names.iter().enumerate().rev() {
                            let n = n.as_ref().expect("simple parameters");
                            if !seen.contains(&n) {
                                seen.push(n);
                                if i < names.len() {
                                    names[i] = Some(n.clone());
                                }
                            }
                        }
                        let holder = new_obj(
                            None,
                            Kind::ArgMap(Box::new(ArgMap {
                                frame: frame.clone(),
                                names: RefCell::new(names),
                            })),
                        );
                        put_hidden(o, "@@argmap", Value::Object(holder));
                        o.args_mapped.set(true);
                    }
                }
                frame.declare("arguments", made, true);
            }
        }
        // a parameter list with an initializer: every parameter name is in its TDZ until its own turn, so a
        // default value that reads a later (or its own) parameter throws instead of finding an outer binding
        if def.params.iter().any(|p| matches!(p, a::Pat::Assign(_))) {
            let mut names = Names(Vec::new());
            for p in &def.params {
                p.visit_with(&mut names);
            }
            let mut vars = frame.vars.borrow_mut();
            for n in names.0 {
                frame.mask.set(frame.mask.get() | name_bit(&n));
                vars.insert(
                    n.as_str().into(),
                    Binding {
                        value: Value::Hole,
                        mutable: true,
                        origin: Origin::Decl,
                        redefined: false,
                    },
                );
            }
        }
        let mut in_params = false;
        for (i, p) in def.params.iter().enumerate() {
            if let Some(Some(name)) = def.param_names.get(i) {
                let value = args.get(i).cloned().unwrap_or(Value::Undefined);
                // the filter already holds every parameter bit: no hash, and a duplicate name
                // (sloppy `function f(a, a)`) still overwrites its slot through `insert`
                frame.vars.borrow_mut().insert(
                    name.clone(),
                    Binding {
                        value,
                        mutable: true,
                        origin: Origin::Decl,
                        redefined: false,
                    },
                );
            } else if let a::Pat::Rest(r) = p {
                in_params = true;
                frame.kind.set(frame.kind.get() | SK_PARAMS);
                let rest = self.array(args.get(i..).unwrap_or(&[]).to_vec());
                self.bind_pattern(&r.arg, rest, &frame, true)?;
            } else {
                in_params = true;
                frame.kind.set(frame.kind.get() | SK_PARAMS);
                self.bind_pattern(
                    p,
                    args.get(i).cloned().unwrap_or(Value::Undefined),
                    &frame,
                    true,
                )?;
            }
        }
        if in_params {
            frame.kind.set(frame.kind.get() & !SK_PARAMS);
        }
        Ok(frame)
    }

    /// The body of a call whose frame `bind_frame` already built.
    pub(crate) fn run_body(&mut self, def: &Rc<FuncDef>, frame: &Rc<Scope>) -> R<Value> {
        self.ensure_body(def)?;
        match def.body() {
            Body::Expr(e) => self.eval(e, frame),
            Body::Block(stmts) => {
                // a parameter list with expressions: the body's `var`s live in a scope of their own (starting from the
                // same-named parameter's value), so closures made in the parameters never see them
                let split = !def.hoisted.is_empty()
                    && def.params.iter().any(|p| !matches!(p, a::Pat::Ident(_)));
                let body_scope;
                let frame = if split {
                    let bf = Scope::new(Some(frame.clone()));
                    bf.kind.set(frame.kind.get() & (SK_VAR | SK_FUNC));
                    bf.strict.set(frame.strict.get());
                    for name in &def.hoisted {
                        let init = frame.vars.borrow().get(name).map(|b| b.value.clone());
                        bf.declare(name, init.unwrap_or(Value::Undefined), true);
                    }
                    body_scope = bf;
                    &body_scope
                } else {
                    declare_hoisted(&def.hoisted, frame);
                    frame
                };
                match self.exec_stmts(stmts, frame) {
                    Ok(()) => Ok(Value::Undefined),
                    Err(Ctl::Return(v)) => Ok(v),
                    Err(e) => Err(e),
                }
            }
        }
    }

    pub fn construct(&mut self, f: &Value, args: &[Value]) -> R<Value> {
        self.construct_with(f, args, f)
    }

    /// [[Construct]](f, args, newTarget): the instance takes its prototype from `new_target.prototype`.
    /// For a native constructor that must read `newTarget.prototype` before it allocates (GetPrototypeFromConstructor
    /// comes first in the spec): reads it now; `construct_with` then reuses the value instead of reading again.
    pub(crate) fn native_proto(&mut self) -> R<()> {
        if let Some(nt) = self.rt.native_nt.take() {
            let p = self.get(&nt, "prototype")?;
            self.rt.native_proto = Some(p);
        }
        Ok(())
    }

    /// OrdinaryCreateFromConstructor's fallback for a closure constructor: a builtin written in JS (`WeakMap`, `Error`)
    /// takes its own `prototype` (the one of the new target's realm), any other function `%Object.prototype%` of that realm.
    fn closure_default_proto(&mut self, f: &Value, new_target: &Value) -> R<Obj> {
        let builtin = matches!(f, Value::Object(o) if matches!(&*o.kind.borrow(),
            Kind::Closure { def, .. } if self.builtin_runs.contains(&def.src.0)));
        if builtin {
            if let Some(p) = self.realm_default_proto(f, new_target)? {
                return Ok(p);
            }
            if let Value::Object(p) = self.get(f, "prototype")? {
                return Ok(p);
            }
            return Ok(self.object_proto.clone());
        }
        let realm = vm::function_realm(self, new_target)?;
        let own = if self.is_vm {
            vm::tag_of(self.realm_id)
        } else {
            0
        };
        if realm != own {
            if let Some(c @ Value::Object(_)) = vm::realm_global(self, realm, "Object") {
                if let Value::Object(p) = self.get(&c, "prototype")? {
                    return Ok(p);
                }
            }
        }
        Ok(self.object_proto.clone())
    }

    /// The `prototype` of the constructor `f`'s counterpart in the realm of `new_target`, when that realm is another one.
    pub(crate) fn realm_default_proto(&mut self, f: &Value, new_target: &Value) -> R<Option<Obj>> {
        let (nt_realm, f_realm) = (
            vm::function_realm(self, new_target)?,
            vm::function_realm(self, f)?,
        );
        if nt_realm == f_realm {
            return Ok(None);
        }
        let Value::Str(name) = self.get(f, "name")? else {
            return Ok(None);
        };
        // the function-kind constructors are not globals: their prototypes are realm intrinsics
        let kind = match &*name {
            "GeneratorFunction" => 1,
            "AsyncFunction" => 2,
            "AsyncGeneratorFunction" => 3,
            _ => 0,
        };
        if kind != 0 {
            let found = vm::with_realm(self, nt_realm, |i| match kind {
                1 => i.rt.generator_function_proto.clone(),
                2 => i.rt.async_function_proto.clone(),
                _ => i.rt.async_generator_function_proto.clone(),
            });
            if let Some(Some(p)) = found {
                return Ok(Some(p));
            }
        }
        match vm::realm_global(self, nt_realm, &name) {
            Some(c @ Value::Object(_)) => Ok(match self.get(&c, "prototype")? {
                Value::Object(p) => Some(p),
                _ => None,
            }),
            _ => Ok(None),
        }
    }

    pub(crate) fn construct_with(
        &mut self,
        f: &Value,
        args: &[Value],
        new_target: &Value,
    ) -> R<Value> {
        let Value::Object(fo) = f else {
            return self.throw_error("TypeError", "value is not a constructor");
        };
        if matches!(&*fo.kind.borrow(), Kind::Proxy(p) if p.callable) {
            return self.proxy_construct(fo, args, new_target);
        }
        // a constructor of another context realm constructs on that realm's Interp
        let tag = fo.realm_tag.get();
        if tag != 0 && tag != self.own_tag() && matches!(&*fo.kind.borrow(), Kind::Closure { .. }) {
            // the checks after the body (a derived constructor's return value, an uninitialised `this`) throw
            // errors of the realm that called `new`: the constructor's own context is gone by then
            let global = self.global.clone();
            let origin = (
                self.lookup(&global, "TypeError"),
                self.lookup(&global, "ReferenceError"),
            );
            let r = vm::on_realm(self, tag, |sub| {
                sub.rt.origin_errors = Some(origin);
                let r = sub.construct_with(f, args, new_target);
                sub.rt.origin_errors = None;
                r
            });
            if let Some(r) = r {
                return r;
            }
        }
        // methods, accessors, async and generator functions have no [[Construct]]; arrows neither
        let is_closure = matches!(&*fo.kind.borrow(), Kind::Closure { def, .. } if !def.arrow && !def.is_async && !def.is_gen && !def.no_prototype);
        // a host callback is a native, but a compiled function: it takes the ordinary [[Construct]] path below
        let is_hostcb = find_own(fo, "@@hostcb").is_some();
        let is_native = !is_hostcb && matches!(&*fo.kind.borrow(), Kind::Native(_));
        let is_class =
            matches!(&*fo.kind.borrow(), Kind::Closure { def, .. } if def.class.is_some());
        if !is_closure && !is_native && !is_hostcb
            || fo.no_ctor.get()
            || (is_native && !native_is_constructor(fo))
        {
            return self.throw_error("TypeError", "value is not a constructor");
        }
        if is_native {
            // natives that act as constructors (Array, RegExp, Object, ...) return their own object.
            // The new target's `prototype` is read after the native's own argument checks (the typed array and
            // ArrayBuffer constructors validate before GetPrototypeFromConstructor).
            self.rt.native_nt = Some(new_target.clone());
            self.rt.native_proto = None;
            // a bound function constructs its target, which already took the prototype from the new target
            let bound = self.rt.bound_target(fo).is_some();
            let r = self.call_as(f, &Value::Undefined, args, true);
            if bound {
                self.rt.constructing = false;
                self.rt.native_nt = None;
                self.rt.native_proto = None;
                return r;
            }
            self.rt.constructing = false;
            self.rt.native_nt = None;
            let early = self.rt.native_proto.take();
            let r = r?;
            // a non-object `prototype` falls back to the constructor's own default prototype
            let read = match early {
                Some(p) => p,
                None => self.get(new_target, "prototype")?,
            };
            let proto = match read {
                Value::Object(p) if !is_symbol_object(&Value::Object(p.clone())) => p,
                // GetPrototypeFromConstructor: the default is the intrinsic of the new target's realm
                _ => match self.realm_default_proto(f, new_target)? {
                    Some(p) => p,
                    None => match self.get(f, "prototype")? {
                        Value::Object(p) => p,
                        _ => self.object_proto.clone(),
                    },
                },
            };
            if !matches!(r, Value::Object(_)) && find_own(fo, "@@wrap").is_some() {
                return Ok(Value::Object(new_obj(Some(proto), Kind::Wrapper(r))));
            }
            // a subclass or Reflect.construct(native, args, other): the fresh object takes the new target's
            // prototype. ponytail: an object passed in by the caller is returned as-is and left alone.
            if let Value::Object(ro) = &r {
                let is_arg = args
                    .iter()
                    .any(|a| matches!(a, Value::Object(x) if Rc::ptr_eq(x, ro)));
                if !is_arg && !matches!(new_target, Value::Object(n) if Rc::ptr_eq(n, fo)) {
                    *ro.proto.borrow_mut() = Some(proto);
                }
            }
            return Ok(r);
        }
        // a closure marked `@@lateproto` (DataView) reads `newTarget.prototype` itself, after its own argument checks
        let late = !matches!(new_target, Value::Object(n) if Rc::ptr_eq(n, fo))
            && find_own(fo, "@@lateproto").is_some();
        let proto = match self.get(if late { f } else { new_target }, "prototype")? {
            Value::Object(p) if !is_symbol_object(&Value::Object(p.clone())) => p,
            _ => self.closure_default_proto(f, new_target)?,
        };
        let this_obj = new_obj(Some(proto), Kind::Plain);
        let ctor_def = match &*fo.kind.borrow() {
            Kind::Closure { def, .. } => Some(def.clone()),
            _ => None,
        };
        if let Some(d) = &ctor_def {
            reserve_props(&this_obj, d.ctor_props.get() as usize);
        }
        let this = Value::Object(this_obj);
        // new.target reaches only closures (a host callback has no new.target of its own)
        self.rt.pending_nt = (!is_hostcb).then(|| new_target.clone());
        let result = if is_class {
            let super_calls = self.rt.super_calls;
            let explicit_derived = matches!(&ctor_def, Some(d) if d.class.as_ref().is_some_and(|c| c.derived && c.explicit_ctor));
            let r = self.init_instance(f, &this, args);
            // a derived constructor that returns no object without ever calling super() leaves `this` uninitialised
            if explicit_derived
                && matches!(&r, Ok(v) if !matches!(v, Value::Undefined) && (!matches!(v, Value::Object(_)) || is_symbol_object(v)))
            {
                self.rt.pending_nt = None;
                return self.throw_origin(
                    "TypeError",
                    "Derived constructors may only return object or undefined",
                );
            }
            if explicit_derived
                && matches!(&r, Ok(v) if !matches!(v, Value::Object(_)))
                && self.rt.super_calls == super_calls
            {
                self.rt.pending_nt = None;
                return self.throw_origin(
                    "ReferenceError",
                    "Must call super constructor in derived class before accessing 'this' or returning from derived constructor",
                );
            }
            r
        } else {
            self.call(f, &this, args)
        };
        self.rt.pending_nt = None;
        let result = result?;
        if let (Some(d), Value::Object(t)) = (&ctor_def, &this) {
            d.ctor_props.set(t.raw_props.borrow().len().min(8) as u8);
        }
        match result {
            r @ Value::Object(_) => Ok(r),
            _ => Ok(this),
        }
    }

    /// A sloppy function's `this` when none is given: the realm's global object (a context's sandbox only when marked, see below).
    pub(crate) fn sloppy_this_global(&self) -> Value {
        // ponytail: a sandbox carrying the hidden `@@thisglobal` mark (the test262 harness's `realm.global`) stands for the
        // realm's global object; a plain `vm.createContext` sandbox does not, as in Node
        if self.is_vm {
            if let Some(sb) = vm::sandbox_of(&self.global_object) {
                if find_own(&sb, "@@thisglobal").is_some() {
                    return Value::Object(sb);
                }
            }
        }
        Value::Object(self.global_object.clone())
    }

    /// The realm tag stored on this realm's functions: 0 for the host, `vm::tag_of` for a context.
    pub(crate) fn own_tag(&self) -> u16 {
        if self.is_vm {
            vm::tag_of(self.realm_id)
        } else {
            0
        }
    }

    /// Throws `name` ("TypeError" or "ReferenceError") from the realm that started the running cross-realm
    /// construction, else from this one.
    fn throw_origin<T>(&mut self, name: &str, msg: &str) -> R<T> {
        let ctor = match (&self.rt.origin_errors, name) {
            (Some((Some(t), _)), "TypeError") => Some(t.clone()),
            (Some((_, Some(r))), "ReferenceError") => Some(r.clone()),
            _ => None,
        };
        match ctor {
            Some(c) => {
                let e = self.construct(&c, &[Value::str(msg)])?;
                Err(Ctl::Throw(e))
            }
            None => self.throw_error(name, msg),
        }
    }

    /// Where to parse `b`, the block body of a function being instantiated, from on its first call (`LazyBody`),
    /// or `None` when the body stays an AST. Only a builtin run of this realm's own (not a shared prelude) is
    /// trusted and kept as text. A body that needs context the wrapper does not give (`super`, private names,
    /// `new.target`, `import.meta`) or is too small to matter stays an AST.
    fn lazy_body(
        &self,
        b: &a::FunctionBody,
        is_async: bool,
        is_gen: bool,
        arrow: bool,
    ) -> Option<LazyBody> {
        if !lazy_bodies_on()
            || !self.builtin_runs.contains(&self.run_id)
            || self.shared_runs.contains(&self.run_id)
        {
            return None;
        }
        lazy_body_in(self.sources.get(&self.run_id)?, b, is_async, is_gen, arrow)
    }

    /// The body of a function being instantiated: lazy when `lazy_body` allows it, else a copy of the AST.
    fn body_in<'a>(
        &mut self,
        b: Option<&'a a::FunctionBody>,
        is_async: bool,
        is_gen: bool,
        arrow: bool,
    ) -> BodyIn<'a> {
        let Some(b) = b else {
            return BodyIn::Eager(Body::Block(Rc::default()));
        };
        match self.lazy_body(b, is_async, is_gen, arrow) {
            Some(l) => BodyIn::Lazy(&b.stmts, l),
            None => BodyIn::Eager(Body::Block(self.shared_body(&b.stmts))),
        }
    }

    /// Parses the body of `def` if it is still text (`LazyBody`): the first call of a function that was kept lazy.
    pub(crate) fn ensure_body(&mut self, def: &FuncDef) -> R<()> {
        if def.body.ast.get().is_some() {
            return Ok(());
        }
        let Some(l) = &def.body.lazy else {
            return Ok(());
        };
        match parse_lazy_body(l) {
            Ok(mut module) => {
                hints::annotate(&mut module, &mut self.ident_hints);
                let stmts = lazy_stmts(module, l.wrap)
                    .expect("a lazy body wrapper has the shape it was built with");
                let _ = def.body.ast.set(Body::Block(Rc::new(stmts)));
                Ok(())
            }
            Err(e) => self.throw_error(
                "SyntaxError",
                &format!("internal error: a builtin function body does not parse again: {e}"),
            ),
        }
    }

    /// A function body's statements. A body of a shared prelude (its AST lives as long as the thread) is shared
    /// between realms, so creating a context does not deep-clone every prelude function; any other body is cloned.
    fn shared_body(&self, stmts: &[a::Stmt]) -> Rc<Vec<a::Stmt>> {
        type Bodies = RefCell<FxMap<(usize, usize), Rc<Vec<a::Stmt>>>>;
        thread_local! {
            static BODIES: Bodies = RefCell::new(FxMap::default());
        }
        if !self.shared_runs.contains(&self.run_id) {
            return Rc::new(stmts.to_vec());
        }
        let key = (stmts.as_ptr() as usize, stmts.len());
        BODIES.with(|m| {
            m.borrow_mut()
                .entry(key)
                .or_insert_with(|| Rc::new(stmts.to_vec()))
                .clone()
        })
    }

    #[allow(clippy::too_many_arguments)]
    fn make_function(
        &mut self,
        name: Option<Rc<str>>,
        params: Vec<a::Pat>,
        body: BodyIn<'_>,
        arrow: bool,
        is_async: bool,
        is_gen: bool,
        bind_self: bool,
        method: bool,
        lo: u32,
        hi: u32,
        scope: &Rc<Scope>,
    ) -> Value {
        let self_run_id = self.run_id;
        let inherit_strict = scope.strict.get();
        let mut annexb_eligible = Vec::new();
        let def = self
            .fn_cache
            .entry((self.run_id, lo))
            .or_insert_with(|| {
                let (block, expr): (Option<&[a::Stmt]>, Option<&a::Expr>) = match &body {
                    BodyIn::Eager(Body::Block(s)) => (Some(&s[..]), None),
                    BodyIn::Eager(Body::Expr(e)) => (None, Some(&**e)),
                    BodyIn::Lazy(s, _) => (Some(*s), None),
                };
                let mut finder = ArgumentsFinder::default();
                if let Some(stmts) = block {
                    stmts.iter().for_each(|s| s.visit_with(&mut finder));
                }
                if let Some(e) = expr {
                    e.visit_with(&mut finder);
                }
                params.visit_with(&mut finder);
                let strict = block.is_some_and(starts_with_use_strict);
                let hoisted = match block {
                    Some(s) => {
                        let mut pnames = Names(Vec::new());
                        params.visit_with(&mut pnames);
                        let mut pnames: Vec<Rc<str>> =
                            pnames.0.iter().map(|n| Rc::from(n.as_str())).collect();
                        if !arrow {
                            pnames.push(Rc::from("arguments"));
                        }
                        let h = hoist_info(s, &pnames);
                        let mut names = h.vars;
                        if !strict && !inherit_strict {
                            annexb_eligible = h.eligible;
                            names.extend(h.annexb);
                        }
                        names
                    }
                    None => Vec::new(),
                };
                let param_names = simple_param_names(&params);
                let param_mask = param_mask(&param_names);
                // the analysis above is all the body is needed for until the first call
                let body = match body {
                    BodyIn::Eager(body) => BodyCell::eager(body),
                    BodyIn::Lazy(stmts, l) => {
                        if lazy_verify_on() {
                            verify_lazy_body(&l, stmts);
                        }
                        BodyCell::lazy(l)
                    }
                };
                Rc::new(FuncDef {
                    name,
                    params,
                    body,
                    arrow,
                    is_async,
                    is_gen,
                    bind_self,
                    no_prototype: !is_gen && (method || is_async),
                    uses_arguments: finder.found && !arrow,
                    uses_new_target: finder.new_target && !arrow,
                    uses_this: finder.uses_this,
                    src: (self_run_id, lo, hi),
                    hoisted,
                    param_names,
                    param_mask,
                    strict,
                    class: None,
                    cstate: Default::default(),
                    no_compile: self.no_compile_define,
                    ctor_props: Cell::new(0),
                })
            })
            .clone();
        for lo in annexb_eligible {
            self.annexb_ok.insert((self_run_id, lo));
        }
        self.closure_from_def(def, scope)
    }

    /// A fresh function object for an already analysed definition.
    fn closure_from_def(&mut self, def: Rc<FuncDef>, scope: &Rc<Scope>) -> Value {
        let (arrow, is_async, is_gen, no_prototype) =
            (def.arrow, def.is_async, def.is_gen, def.no_prototype);
        let kind_proto = match (is_gen, is_async) {
            (true, true) => self.rt.async_generator_function_proto.clone(),
            (true, false) => self.rt.generator_function_proto.clone(),
            (false, true) => self.rt.async_function_proto.clone(),
            (false, false) => None,
        };
        gc_registry::capture_scope(scope);
        crate::mem_trace::census_closure(&def, scope);
        let f = new_obj(
            Some(kind_proto.unwrap_or_else(|| self.function_proto.clone())),
            Kind::Closure {
                def,
                scope: scope.clone(),
            },
        );
        f.realm_tag.set(self.own_tag());
        if is_gen {
            let parent = if is_async {
                self.rt.async_generator_proto.clone()
            } else {
                self.rt.generator_proto.clone()
            };
            put_with(
                &f,
                "prototype",
                Value::Object(new_obj(parent, Kind::Plain)),
                true,
                false,
                false,
            );
        } else if !arrow && !no_prototype {
            // ponytail: the object is built on first use (`ObjData::force_lazy`); the placeholder keeps
            // the key at this index with the same flags, so key order and descriptors do not change.
            let slot = Slot::LazyProto {
                owner: Rc::downgrade(&f),
                parent: self.object_proto.clone(),
            };
            reserve_props(&f, 1);
            push_prop(
                &f,
                &mut f.raw_props.borrow_mut(),
                Prop {
                    key: "prototype".into(),
                    slot,
                    enumerable: false,
                    writable: true,
                    configurable: false,
                },
            );
            f.lazy_proto.set(true);
        }
        Value::Object(f)
    }

    // ----- scopes -----

    /// ToObject of a primitive: its wrapper object (`Object(v)`).
    pub(crate) fn box_primitive(&self, v: Value) -> Obj {
        let proto = match &v {
            Value::Number(_) => self.number_proto.clone(),
            Value::Str(_) => self.string_proto.clone(),
            Value::BigInt(_) => self
                .rt
                .bigint_proto
                .clone()
                .unwrap_or_else(|| self.object_proto.clone()),
            Value::Object(_) => self
                .symbol_ctor
                .as_ref()
                .and_then(|c| match find_in_chain(c, "prototype") {
                    Some(Slot::Data(Value::Object(p))) => Some(p),
                    _ => None,
                })
                .unwrap_or_else(|| self.object_proto.clone()),
            _ => self.bool_proto.clone(),
        };
        new_obj(Some(proto), Kind::Wrapper(v))
    }

    /// The `this` of the nearest scope that binds one. `with` records never supply it.
    /// `this` as an expression reads it: a derived constructor's binding is a ReferenceError until `super()` returns.
    pub(crate) fn this_checked(&mut self, scope: &Rc<Scope>) -> R<Value> {
        match self.this_of(scope) {
            Value::Hole => self.throw_error(
                "ReferenceError",
                "Must call super constructor in derived class before accessing 'this' or returning from derived constructor",
            ),
            v => Ok(v),
        }
    }

    fn this_of(&self, scope: &Rc<Scope>) -> Value {
        let mut cur: &Scope = scope;
        loop {
            if let Some(v) = cur.this_val.borrow().as_ref() {
                return v.clone();
            }
            match cur.parent.as_deref() {
                Some(p) => cur = p,
                None => return Value::Undefined,
            }
        }
    }

    fn lookup(&self, scope: &Rc<Scope>, name: &str) -> Option<Value> {
        let bit = name_bit(name);
        let mut cur: &Scope = scope;
        loop {
            if cur.mask.get() & bit != 0 {
                if let Some(o) = &cur.with {
                    if let Some(v) = self.with_get(o, name) {
                        return Some(v);
                    }
                } else if let Some(b) = cur.vars.borrow().get(name) {
                    return Some(b.value.clone());
                }
            }
            cur = cur.parent.as_deref()?;
        }
    }

    /// `HasBinding` of an object environment record: the property exists and is not blocked by
    /// `Symbol.unscopables`. ponytail: accessors are skipped (no getter calls from `&self`).
    fn with_get(&self, o: &Obj, name: &str) -> Option<Value> {
        let Some(Slot::Data(v)) = find_in_chain(o, name) else {
            return None;
        };
        let id = match self.lookup(&self.global, "Symbol") {
            Some(Value::Object(sym)) => match find_in_chain(&sym, "unscopables") {
                Some(Slot::Data(Value::Object(u))) => match &*u.kind.borrow() {
                    Kind::Symbol { id, .. } => Some(*id),
                    _ => None,
                },
                _ => None,
            },
            _ => None,
        };
        if let Some(id) = id {
            if let Some(Slot::Data(Value::Object(u))) = find_in_chain(o, &format!("@@sym:{id}")) {
                if matches!(find_in_chain(&u, name), Some(Slot::Data(b)) if b.truthy()) {
                    return None;
                }
            }
        }
        Some(v)
    }

    /// `HasBinding` of an object environment record (spec 9.1.1.2.1): `HasProperty` on the record's
    /// object, then a truthy `name` on its `Symbol.unscopables` hides it. Proxy traps and accessors run.
    pub(crate) fn with_has(&mut self, o: &Obj, name: &str) -> R<bool> {
        if !self.has_property(&Value::Object(o.clone()), name)? {
            return Ok(false);
        }
        let key = self.well_known_key("unscopables");
        match self.get(&Value::Object(o.clone()), &key)? {
            Value::Object(u) => Ok(!self.get(&Value::Object(u), name)?.truthy()),
            _ => Ok(true),
        }
    }

    /// The scope that binds `name` on the chain, where a `with` record binds it when `with_has` holds.
    /// `None` when nothing on the chain binds it.
    fn find_binding<'s>(&mut self, scope: &'s Scope, name: &str) -> R<Option<Resolved<'s>>> {
        let bit = name_bit(name);
        let mut cur: &'s Scope = scope;
        loop {
            if cur.mask.get() & bit != 0 {
                if let Some(o) = &cur.with {
                    if self.with_has(o, name)? {
                        return Ok(Some(Resolved::Object(
                            o.clone(),
                            cur.kind.get() & SK_VMGLOBAL != 0,
                        )));
                    }
                } else if cur.vars.borrow().contains_key(name) {
                    return Ok(Some(Resolved::Declared(cur)));
                }
            }
            match cur.parent.as_deref() {
                Some(p) => cur = p,
                None => return Ok(None),
            }
        }
    }

    /// Reads identifier `name` through a chain that holds a `with` record: the value and the `with`
    /// object that supplied it (the `this` of a call). `None` when the name is unresolvable.
    pub(crate) fn with_ref_get(
        &mut self,
        scope: &Rc<Scope>,
        name: &str,
    ) -> R<Option<(Value, Option<Obj>)>> {
        match self.find_binding(scope, name)? {
            Some(Resolved::Object(o, vm_global)) => {
                // GetBindingValue: HasProperty again (the binding may have vanished since ResolveBinding)
                let ov = Value::Object(o.clone());
                if !self.has_property(&ov, name)? {
                    if scope.strict.get() {
                        return self
                            .throw_error("ReferenceError", &format!("{name} is not defined"));
                    }
                    return Ok(Some((Value::Undefined, (!vm_global).then_some(o))));
                }
                let v = self.get(&ov, name)?;
                // a vm sandbox is a global record: a call through it has `undefined` as its `this`
                Ok(Some((v, (!vm_global).then_some(o))))
            }
            Some(Resolved::Declared(s)) => {
                let v = s.vars.borrow().get(name).map(|b| b.value.clone());
                Ok(v.map(|v| (v, None)))
            }
            // the global object inherits from Object.prototype (`toString`, `hasOwnProperty`, ...)
            None => match find_in_chain(&self.object_proto, name) {
                Some(Slot::Data(v)) => Ok(Some((v, None))),
                _ => Ok(None),
            },
        }
    }

    /// Global-scope binding `name` for `delete`: `Some(false)` for a var or function, `Some(true)`
    /// after removing an implicit global, `None` when it is not one of those (lexical or absent).
    pub(crate) fn delete_global_binding(&mut self, name: &str) -> Option<bool> {
        let g = self.global.clone();
        let origin = g.vars.borrow().get(name)?.origin;
        match origin {
            // Node's accessor globals are configurable, so `delete` removes them even as builtins
            Origin::Decl if NODE_ACCESSOR_GLOBALS.iter().any(|a| a.name == name) => {
                g.vars.borrow_mut().remove(name);
                self.unpublish_global(name);
                Some(true)
            }
            // a builtin global that Node leaves configurable (`Map`, `Reflect`) is removed like any property
            Origin::Decl if self.global_prop(name).is_some_and(|p| p.configurable) => {
                g.vars.borrow_mut().remove(name);
                self.unpublish_global(name);
                Some(true)
            }
            Origin::Decl | Origin::Lexical | Origin::SelfName => None,
            Origin::Var | Origin::Attrs(_, false) => Some(false),
            Origin::Prop => {
                g.vars.borrow_mut().remove(name);
                self.unpublish_global(name);
                Some(true)
            }
            Origin::Defined | Origin::Attrs(_, true) => {
                g.vars.borrow_mut().remove(name);
                self.global_object.remove_prop(name);
                self.unpublish_global(name);
                Some(true)
            }
        }
    }

    /// `delete name` (sloppy): a `with` object loses the property; otherwise only a global binding can
    /// be refused or removed.
    fn delete_ident(&mut self, scope: &Rc<Scope>, name: &str) -> R<bool> {
        let bit = name_bit(name);
        let mut cur: Option<&Scope> = Some(scope);
        while let Some(s) = cur {
            if let Some(o) = &s.with {
                if self.with_has(o, name)? {
                    let o = o.clone();
                    return crate::reflect::delete_own(self, &o, name);
                }
            } else if s.mask.get() & bit != 0 && s.vars.borrow().contains_key(name) {
                if !std::ptr::eq(s, &*self.global) {
                    // only an eval-declared `var` is configurable; other declarations refuse
                    let mut vars = s.vars.borrow_mut();
                    if vars.get(name).is_some_and(|b| b.origin == Origin::Prop) {
                        vars.remove(name);
                        return Ok(true);
                    }
                    return Ok(false);
                }
                // `NaN`, `Infinity` and `undefined` are non-configurable properties of the global object
                if self.global_prop(name).is_some_and(|p| !p.configurable) {
                    return Ok(false);
                }
                return Ok(self.delete_global_binding(name).unwrap_or(true));
            }
            cur = s.parent.as_deref();
        }
        Ok(true)
    }

    /// Assigns the identifier `name`. `strict` is the lexical strictness of the writer: an undeclared name then
    /// throws a ReferenceError instead of creating a global.
    /// A write to a read-only global property: dropped in sloppy code; in strict code a TypeError that is always
    /// thrown (the program can see it, whatever the rollout switch says).
    fn refuse_readonly_global(&mut self, name: &str, strict: bool) -> R<()> {
        if !strict {
            return Ok(());
        }
        let g = self.global_object.clone();
        let msg = self.refusal_message(&g, name, Refusal::ReadOnly);
        self.throw_error("TypeError", &msg)
    }

    fn assign_var(&mut self, scope: &Rc<Scope>, name: &str, value: Value, strict: bool) -> R<()> {
        let bit = name_bit(name);
        let mut cur: Option<&Scope> = Some(scope);
        // the sandbox of a vm context on the chain, where an implicit global of the run goes
        let mut vm_sandbox: Option<&Obj> = None;
        while let Some(s) = cur {
            if s.mask.get() & bit == 0 {
                cur = s.parent.as_deref();
                continue;
            }
            if let Some(o) = &s.with {
                if self.with_has(o, name)? {
                    let o = Value::Object(o.clone());
                    // SetMutableBinding: HasProperty again; a strict write to a vanished binding is a ReferenceError
                    if !self.has_property(&o, name)? && strict {
                        return self
                            .throw_error("ReferenceError", &format!("{name} is not defined"));
                    }
                    return self.set_impl(&o, name, value, strict);
                }
                if s.kind.get() & SK_VMGLOBAL != 0 {
                    vm_sandbox = Some(o);
                }
                cur = s.parent.as_deref();
                continue;
            }
            // a getter-only accessor global (`navigator`, `crypto`) refuses the write, as in Node
            if std::ptr::eq(s, &*self.global) && self.global_refuses_writes(name) {
                let g = self.global_object.clone();
                return self.refuse_write(strict, &g, name, Refusal::GetterOnly);
            }
            // `Some(None)`: the binding is in its temporal dead zone
            let outcome = s.vars.borrow_mut().get_mut(name).map(|b| {
                if matches!(b.value, Value::Hole) {
                    return None;
                }
                if b.mutable {
                    b.value = value.clone();
                }
                Some(b.mutable)
            });
            match outcome {
                Some(Some(true)) => {
                    if std::ptr::eq(s, &*self.global) {
                        self.publish_global(name);
                    }
                    return Ok(());
                }
                Some(Some(false)) => {
                    // a sloppy write to a function expression's own name is silently dropped
                    if !strict
                        && s.vars
                            .borrow()
                            .get(name)
                            .is_some_and(|b| b.origin == Origin::SelfName)
                    {
                        return Ok(());
                    }
                    // a read-only property of the global object (`undefined`, `NaN`, `Infinity`), not a `const`:
                    // a sloppy write is dropped, a strict one is a TypeError
                    if std::ptr::eq(s, &*self.global)
                        && matches!(name, "undefined" | "NaN" | "Infinity")
                        && s.vars
                            .borrow()
                            .get(name)
                            .is_some_and(|b| b.origin != Origin::Lexical)
                    {
                        return self.refuse_readonly_global(name, strict);
                    }
                    return self.throw_error("TypeError", "Assignment to constant variable.");
                }
                Some(None) => {
                    return self.throw_error(
                        "ReferenceError",
                        &format!("Cannot access '{name}' before initialization"),
                    )
                }
                None => cur = s.parent.as_deref(),
            }
        }
        // a lexical global of an earlier "use strict" script
        if let Some(sc) = self.strict_script_slot(name) {
            return self.assign_var(&sc, name, value, strict);
        }
        // a property of the global object itself: its [[Set]] decides (an accessor's setter, a data write)
        if self.global_own_slot(name).is_some() {
            let g = Value::Object(self.global_object.clone());
            return self.set_impl(&g, name, value, strict);
        }
        // sloppy-mode implicit global (strict code: a ReferenceError, unless the switch is off)
        self.strict_fail(strict, "ReferenceError", |_| {
            format!("{name} is not defined")
        })?;
        if let Some(sb) = vm_sandbox {
            // in a context, the implicit global is a property of its sandbox (a frozen sandbox ignores it, as sloppy code does)
            let sb = Value::Object(sb.clone());
            return self.set_impl(&sb, name, value, false);
        }
        self.global.declare(name, value, true);
        self.global.set_origin(name, Origin::Prop);
        self.publish_global(name);
        Ok(())
    }

    /// The shared `Rc<str>` for a declared name (see `Interp::names`). The allocation is `intern_key`'s, so a
    /// compiled site's property name and the key stored in an object are the same pointer (`propic::key_eq`).
    fn intern(&mut self, name: &str) -> Rc<str> {
        if let Some(n) = self.names.get(name) {
            return n.clone();
        }
        let n = intern_key(name);
        self.names.insert(n.clone());
        n
    }

    /// Bind (`declare`) or assign (`!declare`) `value` to a pattern.
    fn bind_pattern(
        &mut self,
        pat: &a::Pat,
        value: Value,
        scope: &Rc<Scope>,
        declare: bool,
    ) -> R<()> {
        match pat {
            a::Pat::Ident(id) => {
                if declare {
                    let name = self.intern(&id.id.sym);
                    scope.declare_rc(name, value, true);
                    Ok(())
                } else {
                    self.assign_var(scope, &id.id.sym, value, scope.strict.get())
                }
            }
            a::Pat::Assign(d) => {
                let v = if matches!(value, Value::Undefined) {
                    if let a::Pat::Ident(id) = &*d.left {
                        hint_class_name(self, &d.right, &id.id.sym);
                    }
                    let v = self.eval(&d.right, scope)?;
                    if let a::Pat::Ident(id) = &*d.left {
                        name_if_anonymous_def(&d.right, &v, &id.id.sym);
                    }
                    v
                } else {
                    value
                };
                self.bind_pattern(&d.left, v, scope, declare)
            }
            a::Pat::Expr(e) => self.store(e, value, scope),
            a::Pat::Array(ap) => {
                if !matches!(value, Value::Object(_) | Value::Str(_)) {
                    return self.throw_error("TypeError", "value is not iterable");
                }
                // a plain array whose iteration protocol is intact, a string, a Map/Set: read directly
                let direct = if matches!(&value, Value::Object(o) if matches!(&*o.kind.borrow(), Kind::Array(_)))
                    && !self.array_iter_intact()
                {
                    None
                } else {
                    self.iter_items(&value)
                };
                let Some(items) = direct else {
                    return self.bind_array_lazy(ap, &value, scope, declare);
                };
                for (i, el) in ap.elems.iter().enumerate() {
                    match el {
                        Some(a::Pat::Rest(r)) => {
                            let rest = self.array(items.get(i..).unwrap_or(&[]).to_vec());
                            self.bind_pattern(&r.arg, rest, scope, declare)?;
                        }
                        Some(p) => self.bind_pattern(
                            p,
                            items.get(i).cloned().unwrap_or(Value::Undefined),
                            scope,
                            declare,
                        )?,
                        None => {}
                    }
                }
                Ok(())
            }
            a::Pat::Object(op) => {
                if matches!(value, Value::Undefined | Value::Null) {
                    return self.throw_error("TypeError", "Cannot destructure a nullish value");
                }
                let mut used: Vec<Rc<str>> = Vec::new();
                for p in &op.props {
                    match p {
                        a::ObjectPatProp::KeyValue(kv) => {
                            let k = self.prop_name(&kv.key, scope)?;
                            let loc = self.pat_target_loc(&kv.value, scope, declare)?;
                            let v = self.get(&value, &k)?;
                            used.push(k);
                            self.pat_finish(&kv.value, loc, v, scope, declare)?;
                        }
                        a::ObjectPatProp::Assign(ap) => {
                            let k: Rc<str> = ap.key.id.sym.as_ref().into();
                            let mut v = self.get(&value, &k)?;
                            if matches!(v, Value::Undefined) {
                                if let Some(d) = &ap.value {
                                    hint_class_name(self, d, &k);
                                    v = self.eval(d, scope)?;
                                    name_if_anonymous_def(d, &v, &k);
                                }
                            }
                            used.push(k.clone());
                            self.bind_pattern(&a::Pat::Ident(ap.key.clone()), v, scope, declare)?;
                        }
                        a::ObjectPatProp::Rest(r) => {
                            let rest = self.plain();
                            self.copy_data_properties(&rest, &value, &used)?;
                            self.bind_pattern(&r.arg, Value::Object(rest), scope, declare)?;
                        }
                    }
                }
                Ok(())
            }
            _ => unsupported("pattern kind"),
        }
    }

    /// The reference of a destructuring target that is not itself a pattern (`[a.b] = ..`, `{k: a[i]} = ..`),
    /// evaluated before the value is fetched. A plain binding (`declare`, identifiers) has none.
    fn pat_target_loc<'a>(
        &mut self,
        pat: &'a a::Pat,
        scope: &Rc<Scope>,
        declare: bool,
    ) -> R<Option<Loc<'a>>> {
        if declare {
            return Ok(None);
        }
        match pat {
            a::Pat::Expr(e) => Ok(Some(self.loc_of_deferred(e, None, scope)?)),
            a::Pat::Assign(d) => self.pat_target_loc(&d.left, scope, declare),
            _ => Ok(None),
        }
    }

    /// Stores `value` into a destructuring element: the default initializer when `value` is `undefined`, then
    /// either the pre-evaluated reference `loc` or the nested pattern.
    fn pat_finish(
        &mut self,
        pat: &a::Pat,
        loc: Option<Loc<'_>>,
        value: Value,
        scope: &Rc<Scope>,
        declare: bool,
    ) -> R<()> {
        let Some(loc) = loc else {
            return self.bind_pattern(pat, value, scope, declare);
        };
        let mut value = value;
        if let a::Pat::Assign(d) = pat {
            if matches!(value, Value::Undefined) {
                if let a::Pat::Ident(id) = &*d.left {
                    hint_class_name(self, &d.right, &id.id.sym);
                }
                value = self.eval(&d.right, scope)?;
                if let a::Pat::Ident(id) = &*d.left {
                    name_if_anonymous_def(&d.right, &value, &id.id.sym);
                }
            }
        }
        self.write_loc(&loc, value, scope)
    }

    /// `IteratorStepValue` on a destructuring iterator: `None` once it is done. Any error marks it done (it is
    /// then not closed).
    pub(crate) fn dstr_step(
        &mut self,
        iter: &Value,
        next: &Value,
        done: &mut bool,
    ) -> R<Option<Value>> {
        let r = match self.call(next, iter, &[]) {
            Ok(r) => r,
            Err(e) => {
                *done = true;
                return Err(e);
            }
        };
        if !matches!(r, Value::Object(_)) || is_symbol_object(&r) {
            *done = true;
            return self.throw_error("TypeError", "Iterator result is not an object");
        }
        let finished = match self.get(&r, "done") {
            Ok(d) => d.truthy(),
            Err(e) => {
                *done = true;
                return Err(e);
            }
        };
        if finished {
            *done = true;
            return Ok(None);
        }
        match self.get(&r, "value") {
            Ok(v) => Ok(Some(v)),
            Err(e) => {
                *done = true;
                Err(e)
            }
        }
    }

    /// `IteratorClose`: `return()` is looked up and called; with a throw completion its own errors are
    /// dropped, otherwise they propagate and a non-object result is a TypeError.
    pub(crate) fn iterator_close(&mut self, iter: &Value, completion_is_throw: bool) -> R<()> {
        let ret = match self.get(iter, "return") {
            Ok(r) => r,
            Err(e) => return if completion_is_throw { Ok(()) } else { Err(e) },
        };
        if matches!(ret, Value::Undefined | Value::Null) {
            return Ok(());
        }
        let r = match self.call(&ret, iter, &[]) {
            Ok(r) => r,
            Err(e) => return if completion_is_throw { Ok(()) } else { Err(e) },
        };
        if !completion_is_throw && (!matches!(r, Value::Object(_)) || is_symbol_object(&r)) {
            return self.throw_error("TypeError", "Iterator result is not an object");
        }
        Ok(())
    }

    /// Array destructuring that steps the iterator one element at a time, closing it when the pattern ends
    /// early or an element's evaluation is abrupt.
    fn bind_array_lazy(
        &mut self,
        ap: &a::ArrayPat,
        value: &Value,
        scope: &Rc<Scope>,
        declare: bool,
    ) -> R<()> {
        let Some((iter, next)) = self.get_iterator(value)? else {
            return self.throw_error("TypeError", "value is not iterable");
        };
        let mut done = false;
        let res = self.bind_array_elems(ap, &iter, &next, &mut done, scope, declare);
        match res {
            Ok(()) => {
                if !done {
                    self.iterator_close(&iter, false)?;
                }
                Ok(())
            }
            Err(e) => {
                if !done {
                    let is_throw = matches!(e, Ctl::Throw(_));
                    // a `return()` completion's own failure replaces the original completion
                    self.iterator_close(&iter, is_throw)?;
                }
                Err(e)
            }
        }
    }

    fn bind_array_elems(
        &mut self,
        ap: &a::ArrayPat,
        iter: &Value,
        next: &Value,
        done: &mut bool,
        scope: &Rc<Scope>,
        declare: bool,
    ) -> R<()> {
        for el in &ap.elems {
            match el {
                None => {
                    if !*done {
                        self.dstr_step(iter, next, done)?;
                    }
                }
                Some(a::Pat::Rest(r)) => {
                    let loc = self.pat_target_loc(&r.arg, scope, declare)?;
                    let mut rest = Vec::new();
                    while !*done {
                        match self.dstr_step(iter, next, done)? {
                            Some(v) => rest.push(v),
                            None => break,
                        }
                    }
                    let rest = self.array(rest);
                    self.pat_finish(&r.arg, loc, rest, scope, declare)?;
                }
                Some(p) => {
                    let loc = self.pat_target_loc(p, scope, declare)?;
                    let v = if *done {
                        Value::Undefined
                    } else {
                        self.dstr_step(iter, next, done)?
                            .unwrap_or(Value::Undefined)
                    };
                    self.pat_finish(p, loc, v, scope, declare)?;
                }
            }
        }
        Ok(())
    }

    // ----- entry points -----

    /// Evaluate a script in the global scope; the value is that of the last expression statement.
    pub fn run(&mut self, source: &str) -> R<Value> {
        let source = &*builtins::to_source(source);
        if too_nested(source) {
            return self.throw_error("RangeError", STACK_OVERFLOW);
        }
        let t = std::time::Instant::now();
        let parsed = thaw_parser::parse_javascript(source);
        if self.builtin_pending {
            mem_trace::note_parse(t.elapsed(), source.len());
        }
        self.run_parsed(source, parsed, true)
    }

    /// [`run`](Self::run) for a main file. Node runs a plain `.js` main as a sloppy CommonJS script, so it is
    /// parsed as a script first; only text that fails as a script (import/export, top-level await) is parsed
    /// as a module.
    pub(crate) fn run_main_source(&mut self, source: &str) -> R<Value> {
        let source = &*builtins::to_source(source);
        if too_nested(source) {
            return self.throw_error("RangeError", STACK_OVERFLOW);
        }
        // like `node`, text that is not a valid script is retried as an ES module (syntax detection);
        // THAW_JS_GOAL=script (the test262 runner) pins the script goal, so module-only syntax is a SyntaxError
        let parsed = thaw_parser::parse_javascript_script(source).or_else(|e| {
            if std::env::var_os("THAW_JS_GOAL").is_some_and(|g| g == "script") {
                Err(e)
            } else {
                thaw_parser::parse_javascript(source)
            }
        });
        self.outline_main = true;
        let r = self.run_parsed(source, parsed, true);
        self.outline_main = false;
        r
    }

    /// Like [`run`](Self::run) for `eval` / `new Function` text: parsed as a sloppy-mode script.
    pub fn run_sloppy(&mut self, source: &str) -> R<Value> {
        let source = &*builtins::to_source(source);
        if too_nested(source) {
            return self.throw_error("RangeError", STACK_OVERFLOW);
        }
        let parsed = thaw_parser::parse_javascript_script(source);
        if let Err(msg) = &parsed {
            return self.throw_error("SyntaxError", msg);
        }
        self.run_parsed(source, parsed, false)
    }

    /// `script`: a top-level script, whose vars and functions are non-configurable globals; an
    /// indirect `eval` declares configurable ones.
    fn run_parsed(
        &mut self,
        source: &str,
        parsed: Result<a::Module, String>,
        script: bool,
    ) -> R<Value> {
        // a run that starts while another script is executing (a lazily evaluated prelude or loader, a nested
        // `run_sloppy`) must give the running script its run id back: `(run_id, span)` keys the function cache, so a
        // leaked id made the rest of that script create functions from the other script's cached definitions
        let saved_run = self.run_id;
        let r = self.run_parsed_inner(source, parsed, script);
        self.run_id = saved_run;
        r
    }

    fn run_parsed_inner(
        &mut self,
        source: &str,
        parsed: Result<a::Module, String>,
        script: bool,
    ) -> R<Value> {
        // a source that does not parse is a SyntaxError object (the host prints it as `Uncaught SyntaxError: ...`)
        let mut module = match parsed {
            Ok(m) => m,
            Err(e) => return self.throw_error("SyntaxError", &e),
        };
        hints::annotate(&mut module, &mut self.ident_hints);
        self.run_id = next_run_id();
        self.mark_builtin_run();
        self.sources.insert(self.run_id, Rc::from(source));
        let stmts = module_stmts(module)?;
        self.run_global(&stmts, script)
    }

    /// The `var` scope names of `stmts` (a function body, script or eval text). Sloppy code registers its Annex B
    /// block functions as eligible to assign their var binding when evaluated. Returns `(vars, annexb)`.
    fn hoist(
        &mut self,
        stmts: &[a::Stmt],
        params: &[Rc<str>],
        strict: bool,
    ) -> (Vec<Rc<str>>, Vec<Rc<str>>) {
        let h = hoist_info(stmts, params);
        if strict {
            return (h.vars, Vec::new());
        }
        for lo in h.eligible {
            self.annexb_ok.insert((self.run_id, lo));
        }
        (h.vars, h.annexb)
    }

    /// CanDeclareGlobalFunction for a new Annex B name: a lexical global of that name, a non-extensible global
    /// object, or a non-configurable property that is no writable enumerable data property refuses it.
    fn annexb_global_ok(&self, name: &str) -> bool {
        if self
            .global
            .vars
            .borrow()
            .get(name)
            .is_some_and(|b| b.origin == Origin::Lexical)
        {
            return false;
        }
        match self.global_prop(name) {
            None => self.global_object.ext.get() == 0,
            Some(p) => {
                p.configurable || (p.enumerable && p.writable && matches!(p.slot, Slot::Data(_)))
            }
        }
    }

    /// GlobalDeclarationInstantiation steps 3-12 (early errors, before anything is declared): a lexical name
    /// that is already a var or lexical global, or a restricted (non-configurable) global property, and a var
    /// name that is already a lexical global, throw a SyntaxError; a function or var the global object cannot
    /// define throws a TypeError.
    fn check_global_declarations(&mut self, stmts: &[a::Stmt], vars: &[Rc<str>]) -> R<()> {
        let origin_of = |it: &Self, n: &str| it.global.vars.borrow().get(n).map(|b| b.origin);
        for n in lexical_names(stmts) {
            let restricted = self.global_prop(&n).is_some_and(|p| !p.configurable);
            if restricted
                || self.strict_script_lex.contains(&n)
                || matches!(origin_of(self, &n), Some(Origin::Var | Origin::Lexical))
            {
                return self.throw_error(
                    "SyntaxError",
                    &format!("Identifier '{n}' has already been declared"),
                );
            }
        }
        for n in vars {
            if self.strict_script_lex.contains(n) || origin_of(self, n) == Some(Origin::Lexical) {
                return self.throw_error(
                    "SyntaxError",
                    &format!("Identifier '{n}' has already been declared"),
                );
            }
        }
        if let Some(n) = self.undefinable_global(stmts, vars) {
            return self.throw_error("TypeError", &format!("Cannot declare global '{n}'"));
        }
        if starts_with_use_strict(stmts) {
            self.strict_script_lex.extend(lexical_names(stmts));
        }
        Ok(())
    }

    /// Declares and hoists the top-level `stmts` in the global scope, then runs them.
    fn run_global(&mut self, stmts: &[a::Stmt], script: bool) -> R<Value> {
        let outline = std::mem::take(&mut self.outline_main);
        let global = self.global.clone();
        let origin = if script { Origin::Var } else { Origin::Prop };
        let strict_program = starts_with_use_strict(stmts);
        let (vars, annexb) = self.hoist(stmts, &[], strict_program);
        if script {
            self.check_global_declarations(stmts, &vars)?;
        }
        for name in vars
            .iter()
            .chain(annexb.iter().filter(|n| self.annexb_global_ok(n)))
        {
            global.declare_global_var(name, origin);
        }
        // a program-level "use strict": its statements run in a strict child scope (its vars are the
        // hoisted globals), and its functions close over that scope so their frames are strict too
        let strict = strict_program.then(|| {
            let sc = Scope::new(Some(global.clone()));
            sc.strict.set(true);
            sc
        });
        self.declare_tdz(stmts, strict.as_ref().unwrap_or(&global));
        if let Some(sc) = &strict {
            if script && !lexical_names(stmts).is_empty() {
                self.strict_script_scopes.push(sc.clone());
            }
        }
        match &strict {
            None => self.hoist_functions(stmts, &global)?,
            Some(sc) => {
                for s in stmts {
                    if let a::Stmt::Decl(a::Decl::Fn(f)) = s {
                        let name = self.intern(&f.ident.sym);
                        let func = self.function_decl_value(name.clone(), &f.function, sc)?;
                        global.declare_rc(name, func, true);
                    }
                }
            }
        }
        for s in stmts {
            if let a::Stmt::Decl(a::Decl::Fn(f)) = s {
                global.set_origin(&f.ident.sym, origin);
            }
        }
        let scope = strict.as_ref().unwrap_or(&global);
        if !outline {
            return self.run_hoisted(stmts, scope);
        }
        // the main script: a top-level loop that the analyzer accepts runs compiled (its names stay free names)
        let mut last = Value::Undefined;
        for s in stmts {
            if let a::Stmt::Expr(e) = s {
                last = self.eval(&e.expr, scope)?;
            } else if compile::outline_candidate(s) {
                match self.run_loop_outlined(s, scope) {
                    Some(r) => r?,
                    None => self.exec(s, scope)?,
                }
            } else {
                self.exec(s, scope)?;
            }
        }
        Ok(last)
    }

    /// `run` for builtin JS (a prelude, or a native's JS helper): the run id is recorded in `builtin_runs`, so
    /// its code never throws on a refused write (`strict.rs`). Every builtin run goes through here.
    pub(crate) fn run_builtin(&mut self, source: &str) -> R<Value> {
        let routed = thaw_node_builtins::route_error_codes(source, call_frames::NODE_CODE_HELPER);
        let source = routed.as_deref().unwrap_or(source);
        self.builtin_pending = true;
        let floor = next_run_id();
        let r = self.run(source);
        self.builtin_pending = false;
        self.evict_unheld_defs(floor);
        r
    }

    /// Drops the cached definitions of the runs started after `floor` (a run id taken before them) that no closure
    /// holds. A prelude is one IIFE whose definition holds a copy of the whole prelude's AST and is never
    /// instantiated again once it has returned; keeping it in `fn_cache` cost about 8 MB of an idle start. A
    /// definition a later evaluation needs is rebuilt from the AST, as after `evict_dead_defs`.
    fn evict_unheld_defs(&mut self, floor: u32) {
        self.fn_cache
            .retain(|(run, _), def| *run <= floor || Rc::strong_count(def) > 1);
    }

    /// Records the run id just assigned as builtin when the run was started by `run_builtin`.
    fn mark_builtin_run(&mut self) {
        if std::mem::take(&mut self.builtin_pending) {
            self.builtin_runs.insert(self.run_id);
        }
    }

    /// A `'static` prelude: `run`, except that a vm realm reuses the parse and annotation of the same
    /// text (`run_shared`). Builtin, as `run_builtin`.
    pub(crate) fn run_prelude(&mut self, src: &'static str) -> R<Value> {
        let src = call_frames::routed_builtin_source(src);
        self.builtin_pending = true;
        let floor = next_run_id();
        let r = if self.share_preludes {
            self.run_shared(src)
        } else {
            self.run(src)
        };
        self.builtin_pending = false;
        self.evict_unheld_defs(floor);
        r
    }

    /// `run` for a prelude, parsed and annotated once per thread. The cache key is the text (pointer
    /// and length; `'static` text is never freed or reused) and the hint base, because annotation
    /// bakes hint indices into the AST. Each realm still gets its own hint slots, `run_id` entry in
    /// `sources`, and function caches.
    // ponytail: the cache lives as long as the thread (~60 KB of prelude AST per thread, no eviction).
    fn run_shared(&mut self, src: &'static str) -> R<Value> {
        let base = self.ident_hints.len();
        let key = (src.as_ptr() as usize, src.len(), base);
        let hit = SHARED_PRELUDES.with(|c| c.borrow().get(&key).cloned());
        let shared = match hit {
            Some(shared) => {
                self.ident_hints.extend(
                    shared
                        .hint_bits
                        .iter()
                        .map(|&bit| hints::HintSlot::new(bit)),
                );
                shared
            }
            None => {
                #[cfg(test)]
                PRELUDE_PARSES.with(|n| n.set(n.get() + 1));
                let mut module =
                    thaw_parser::parse_javascript(src).map_err(|e| Ctl::Throw(Value::str(&e)))?;
                hints::annotate(&mut module, &mut self.ident_hints);
                let shared = Rc::new(SharedRun {
                    run_id: next_run_id(),
                    stmts: Rc::new(module_stmts(module)?),
                    source: Rc::from(src),
                    hint_bits: self.ident_hints[base..].iter().map(|s| s.bit).collect(),
                });
                SHARED_PRELUDES.with(|c| c.borrow_mut().insert(key, shared.clone()));
                shared
            }
        };
        self.run_id = shared.run_id;
        self.shared_runs.insert(shared.run_id);
        self.mark_builtin_run();
        self.sources.insert(shared.run_id, shared.source.clone());
        self.run_global(&shared.stmts, true)
    }

    /// Runs `stmts` whose functions are already hoisted; the value is that of the last expression
    /// statement.
    fn run_hoisted(&mut self, stmts: &[a::Stmt], scope: &Rc<Scope>) -> R<Value> {
        let mut last = Value::Undefined;
        for s in stmts {
            if let a::Stmt::Expr(e) = s {
                last = self.eval(&e.expr, scope)?;
            } else {
                self.exec(s, scope)?;
            }
        }
        Ok(last)
    }

    /// Runs a `node:vm` script (no sandbox) in this realm: a sloppy script, as `run_sloppy`, with a SyntaxError that
    /// names the script file (`script_filename`).
    pub(crate) fn run_vm_plain(&mut self, source: &str) -> R<Value> {
        let module = self.parse_vm_script(source)?;
        self.run_parsed(source, Ok(module), false)
    }

    /// Parses a `node:vm` script in this realm. A failure throws a SyntaxError here, with the script file in effect.
    pub(crate) fn parse_vm_script(&mut self, source: &str) -> R<a::Module> {
        let source = &*builtins::to_source(source);
        if too_nested(source) {
            return self.throw_error("RangeError", STACK_OVERFLOW);
        }
        match thaw_parser::parse_javascript_script_located(source) {
            Ok(module) => Ok(module),
            Err(f) => {
                let file = self.script_filename.clone();
                self.throw_syntax(file.as_deref(), source, &f)
            }
        }
    }

    /// The SyntaxError of a failed parse. With a script file, its `stack` is V8's shape: `file:line`, the source line,
    /// a caret under the column, a blank line, then `SyntaxError: message`. No frames follow it yet.
    pub(crate) fn throw_syntax<T>(
        &mut self,
        file: Option<&str>,
        source: &str,
        f: &thaw_parser::SyntaxFailure,
    ) -> R<T> {
        let Some(file) = file else {
            return self.throw_error("SyntaxError", &f.message);
        };
        let line = source.lines().nth(f.line as usize - 1).unwrap_or("");
        let caret = " ".repeat(f.col as usize - 1);
        let stack = format!(
            "{file}:{}\n{line}\n{caret}^\n\nSyntaxError: {}",
            f.line, f.message
        );
        let err = self.make_error("SyntaxError", &f.message)?;
        if let Value::Object(o) = &err {
            put_hidden(o, "stack", Value::str(&stack));
        }
        Err(Ctl::Throw(err))
    }

    /// A `node:vm` script run in a context whose scope chain is `scope -> with(sandbox) -> global` (see vm.rs).
    /// The script's vars and functions are properties of `sandbox`, so reads and writes reach it live; a frozen or
    /// non-extensible sandbox refuses them, and they stay bindings of `scope`. `lets` and `vars` name the let/const/class
    /// and var/function declarations of earlier runs.
    pub(crate) fn run_vm_script(
        &mut self,
        source: &str,
        scope: &Rc<Scope>,
        sandbox: &Obj,
        lets: &mut Vec<Rc<str>>,
        vars: &mut Vec<Rc<str>>,
    ) -> R<Value> {
        let mut module = self.parse_vm_script(source)?;
        hints::annotate(&mut module, &mut self.ident_hints);
        self.run_id = next_run_id();
        self.sources.insert(self.run_id, Rc::from(source));
        let mut stmts = Vec::new();
        for item in module.body {
            match item {
                a::ModuleItem::Stmt(s) => stmts.push(s),
                a::ModuleItem::ModuleDecl(_) => return unsupported("esm-syntax"),
            }
        }
        let (mut names, annexb) = self.hoist(&stmts, &[], false);
        names.extend(annexb);
        let lexicals = lexical_names(&stmts);
        // Redeclaration is an early error: checked before any of the script runs. A let/const/class conflicts with
        // any name the context's script scope or an earlier var/function holds; a var or function conflicts with an
        // earlier let/const/class.
        // ponytail: a let vs a `var` the host put on the sandbox is not checked.
        let clash = lexicals
            .iter()
            .find(|n| scope.vars.borrow().contains_key(n) || vars.contains(n))
            .or_else(|| names.iter().find(|n| lets.contains(n)));
        if let Some(name) = clash {
            let message = format!("Identifier '{name}' has already been declared");
            return self.throw_error("SyntaxError", &message);
        }
        for name in lexicals {
            if !lets.contains(&name) {
                lets.push(name);
            }
        }
        for name in &names {
            if !vars.contains(name) {
                vars.push(name.clone());
            }
            if find_in_chain(sandbox, name).is_some() {
                continue;
            }
            // a frozen or non-extensible sandbox refuses the var: it stays a binding of the script scope
            if sandbox.frozen.get() || sandbox.ext.get() != 0 {
                scope.declare_if_absent(name);
            } else {
                put(sandbox, name, Value::Undefined);
                // a script-level var is non-configurable: `delete` of it returns false
                if let Some(i) = sandbox.position(name) {
                    sandbox.raw_props.borrow_mut()[i].configurable = false;
                }
            }
        }
        // the functions are hoisted into `scope` and then moved to the sandbox, where they are read and written
        self.hoist_functions(&stmts, scope)?;
        for s in &stmts {
            if let a::Stmt::Decl(a::Decl::Fn(f)) = s {
                let name = self.intern(&f.ident.sym);
                if find_in_chain(sandbox, &name).is_some() {
                    let value = scope.vars.borrow().get(&name).map(|b| b.value.clone());
                    scope.vars.borrow_mut().remove(&name);
                    if let Some(value) = value {
                        self.set_impl(&Value::Object(sandbox.clone()), &name, value, false)?;
                    }
                }
            }
        }
        self.run_hoisted(&stmts, scope)
    }

    /// Compile a function literal (`function (a, b) { ... }` expression source) in the global scope.
    pub fn eval_function(&mut self, source: &str) -> R<Value> {
        if let (Some(script), Some(sb)) =
            (self.vm_script.clone(), vm::sandbox_of(&self.global_object))
        {
            let src = format!("({source})");
            return self.run_vm_script(&src, &script, &sb, &mut Vec::new(), &mut Vec::new());
        }
        self.run_sloppy(&format!("({source})"))
    }

    /// `eval_function` for an ES-module factory (the runtime ESM loader's only caller): parsed with the module
    /// goal, so `import.meta` and `import()` parse and reach their hooks. `eval_function` keeps the script goal.
    pub(crate) fn eval_module_function(&mut self, source: &str) -> R<Value> {
        let text = format!("({})", builtins::to_source(source));
        if too_nested(&text) {
            return self.throw_error("RangeError", STACK_OVERFLOW);
        }
        match thaw_parser::parse_javascript_module_located(&text) {
            Ok((module, _)) => self.run_parsed(&text, Ok(module), false),
            Err(failure) => self.throw_error("SyntaxError", &failure.message),
        }
    }

    fn is_intrinsic_eval(&self, f: &Value) -> bool {
        matches!((f, &self.intrinsic_eval), (Value::Object(o), Some(e)) if Rc::ptr_eq(o, e))
    }

    /// Records `v` as the completion value of the direct eval running at this call depth. Nested calls
    /// run at a deeper depth and never reach the slot.
    fn note_completion(&mut self, v: Value) {
        let depth = self.depth;
        if let Some((d, slot)) = self.eval_completion.as_mut() {
            if *d == depth {
                *slot = v;
            }
        }
    }

    /// The completion value of the direct eval running at this call depth (`undefined` outside one).
    fn current_completion(&self) -> Value {
        match &self.eval_completion {
            Some((d, v)) if *d == self.depth => v.clone(),
            _ => Value::Undefined,
        }
    }

    /// An `if` or loop statement's completion starts `undefined` (ECMA-262 UpdateEmpty).
    fn reset_completion(&mut self) {
        let depth = self.depth;
        if let Some((d, slot)) = self.eval_completion.as_mut() {
            if *d == depth {
                *slot = Value::Undefined;
            }
        }
    }

    /// A direct `eval(src)` from `scope` (PerformEval with a direct call). The code runs in a child scope
    /// of the caller: `let`/`const`/`class` stay in it, a sloppy `var` or function goes to the caller's
    /// variable scope, a strict caller or `"use strict"` text gets its own. Its `this`, `arguments` and
    /// `new.target` are the caller's. Returns the completion value.
    pub(crate) fn direct_eval(&mut self, src: &str, scope: &Rc<Scope>) -> R<Value> {
        let src = &*builtins::to_source(src);
        if too_nested(src) {
            return self.throw_error("RangeError", STACK_OVERFLOW);
        }
        let (new_target, class_field) = eval_frame_flags(scope);
        let cx = thaw_parser::EvalContext {
            strict: scope.strict.get(),
            new_target,
            super_prop: self.lookup(scope, "%home").is_some(),
            class_field,
            super_call: eval_super_call(scope),
        };
        // the text may name only the private names of the classes around the call
        let privates = eval_private_names(scope);
        let mut module = match thaw_parser::parse_javascript_eval_in_class(src, cx, &privates) {
            Ok(m) => m,
            Err(msg) => return self.throw_error("SyntaxError", &msg),
        };
        hints::annotate(&mut module, &mut self.ident_hints);
        let stmts = module_stmts(module)?;
        let strict = scope.strict.get() || starts_with_use_strict(&stmts);
        let lex = Scope::new(Some(scope.clone()));
        if strict {
            lex.strict.set(true);
            lex.kind.set(SK_VAR);
        }
        let var_scope = if strict {
            lex.clone()
        } else {
            var_target(scope)
        };
        let saved_run = self.run_id;
        self.run_id = next_run_id();
        self.sources.insert(self.run_id, Rc::from(src));
        let (mut names, annexb) = self.hoist(&stmts, &[], strict);
        let at_global = Rc::ptr_eq(&var_scope, &self.global);
        if !strict
            && var_scope.kind.get() & SK_PARAMS != 0
            && names.iter().any(|n| &**n == "arguments")
            && (var_scope.kind.get() & SK_FUNC != 0
                || var_scope.mask.get() & name_bit("arguments") != 0)
        {
            self.run_id = saved_run;
            return self.throw_error(
                "SyntaxError",
                "Identifier 'arguments' has already been declared",
            );
        }
        // an eval in a parameter expression may not redeclare a parameter (the function's own name is shadowable)
        if !strict && var_scope.kind.get() & SK_PARAMS != 0 {
            let clash = names.iter().find(|n| {
                var_scope
                    .vars
                    .borrow()
                    .get(n)
                    .is_some_and(|b| b.origin != Origin::SelfName)
            });
            if let Some(name) = clash {
                let msg = format!("Identifier '{name}' has already been declared");
                self.run_id = saved_run;
                return self.throw_error("SyntaxError", &msg);
            }
        }
        if !strict {
            let early = names
                .iter()
                .find(|n| {
                    lexical_between(scope, &var_scope, n)
                        || (at_global && self.strict_script_lex.contains(*n))
                })
                .map(|name| {
                    (
                        "SyntaxError",
                        format!("Identifier '{name}' has already been declared"),
                    )
                });
            let early = early.or_else(|| {
                if !at_global {
                    return None;
                }
                self.undefinable_global(&stmts, &names)
                    .map(|name| ("TypeError", format!("Cannot declare global '{name}'")))
            });
            if let Some((class, msg)) = early {
                self.run_id = saved_run;
                return self.throw_error(class, &msg);
            }
            // B.3.3.3: a block function whose `var` would clash with an enclosing lexical binding (or
            // cannot be declared on the global object) gets no var binding
            names.extend(annexb.into_iter().filter(|n| {
                !lexical_between(scope, &var_scope, n) && (!at_global || self.annexb_global_ok(n))
            }));
        }
        let saved_completion = self.eval_completion.replace((self.depth, Value::Undefined));
        let outcome = self.run_direct_eval(&stmts, &names, &lex, &var_scope, strict);
        let completion = self
            .eval_completion
            .take()
            .map_or(Value::Undefined, |(_, v)| v);
        self.eval_completion = saved_completion;
        self.run_id = saved_run;
        outcome.map(|()| completion)
    }

    /// The first name of sloppy eval code that CanDeclareGlobalVar / CanDeclareGlobalFunction refuses: a
    /// new name on a non-extensible global object, or a function over a property that is neither
    /// configurable nor a writable enumerable data property.
    fn undefinable_global(&self, stmts: &[a::Stmt], names: &[Rc<str>]) -> Option<Rc<str>> {
        let extensible = self.global_object.ext.get() == 0;
        let fn_names: Vec<&str> = stmts
            .iter()
            .filter_map(|s| match s {
                a::Stmt::Decl(a::Decl::Fn(f)) => Some(&*f.ident.sym),
                _ => None,
            })
            .collect();
        names.iter().find_map(|n| {
            let ok = match self.global_prop(n) {
                None => extensible,
                Some(p) if fn_names.contains(&&**n) => {
                    p.configurable
                        || (p.enumerable && p.writable && matches!(p.slot, Slot::Data(_)))
                }
                Some(_) => true,
            };
            (!ok).then(|| n.clone())
        })
    }

    /// The declaration instantiation and the statements of a direct eval (see `direct_eval`).
    fn run_direct_eval(
        &mut self,
        stmts: &[a::Stmt],
        names: &[Rc<str>],
        lex: &Rc<Scope>,
        var_scope: &Rc<Scope>,
        strict: bool,
    ) -> R<()> {
        let origin = if strict { Origin::Decl } else { Origin::Prop };
        let is_global = Rc::ptr_eq(var_scope, &self.global);
        for name in names {
            if !var_scope.vars.borrow().contains_key(name) {
                var_scope.declare_with(name.clone(), Value::Undefined, true, origin);
            }
        }
        for s in stmts {
            if let a::Stmt::Decl(a::Decl::Fn(f)) = s {
                let name = self.intern(&f.ident.sym);
                let func = self.function_decl_value(name.clone(), &f.function, lex)?;
                // an existing global binding keeps its attributes: only its value is replaced
                let mut vars = var_scope.vars.borrow_mut();
                match vars.get_mut(&name) {
                    Some(b) => {
                        b.value = func;
                        // CreateGlobalFunctionBinding: a configurable global property becomes a plain
                        // enumerable, writable, configurable data property
                        if is_global
                            && matches!(
                                b.origin,
                                Origin::Decl
                                    | Origin::Defined
                                    | Origin::Prop
                                    | Origin::Attrs(_, true)
                            )
                        {
                            b.origin = Origin::Prop;
                            b.mutable = true;
                        }
                    }
                    None => {
                        drop(vars);
                        var_scope.declare_with(name, func, true, origin);
                    }
                }
            }
        }
        // `let`/`const`/class of the eval text are in their temporal dead zone until declared
        self.declare_tdz(stmts, lex);
        for s in stmts {
            self.exec(s, lex)?;
        }
        Ok(())
    }

    /// Run a CommonJS-style script and return `module.exports`. Parsed like a main file (sloppy script first).
    pub fn run_commonjs(&mut self, source: &str) -> R<Value> {
        let module = Value::Object(self.plain());
        let exports = Value::Object(self.plain());
        self.set(&module, "exports", exports.clone())?;
        self.global.declare("module", module.clone(), true);
        self.global.declare("exports", exports, true);
        self.run_main_source(source)?;
        self.get(&module, "exports")
    }

    /// Define a global `require(name)` serving preloaded module exports (for standalone runs).
    pub fn install_require(&mut self, modules: Vec<(String, Value)>) {
        let f = self.native(move |it, _, args| {
            let name = it.to_str(&args.first().cloned().unwrap_or(Value::Undefined));
            match modules.iter().find(|(n, _)| **n == *name) {
                Some((_, v)) => Ok(v.clone()),
                None => it.throw_error("Error", &format!("Cannot find module '{name}'")),
            }
        });
        self.global.declare("require", f, true);
    }

    /// Test262 host hook: a hidden global `__thaw_eval_script(src)` that runs `src` as a Script in the global
    /// scope (global let/const/class persist; vars/functions are non-configurable), like `$262.evalScript`.
    pub fn install_eval_script(&mut self) {
        let f = self.native(|it, _, args| {
            let src = it.to_str(&args.first().cloned().unwrap_or(Value::Undefined));
            let src = &*builtins::to_source(&src);
            let parsed = thaw_parser::parse_javascript_script(src);
            if let Err(msg) = &parsed {
                return it.throw_error("SyntaxError", msg);
            }
            let saved = it.run_id;
            let r = it.run_parsed(src, parsed, true);
            it.run_id = saved;
            r
        });
        self.global.declare("__thaw_eval_script", f, true);
    }

    /// Call `exports[name](...args)`.
    pub fn call_export(&mut self, exports: &Value, name: &str, args: &[Value]) -> R<Value> {
        let f = self.get(exports, name)?;
        if !f.is_callable() {
            return self.throw_error("TypeError", &format!("{name} is not a function"));
        }
        self.call(&f, exports, args)
    }

    // ----- statements -----

    fn function_value(
        &mut self,
        name: Option<Rc<str>>,
        f: &a::Function,
        scope: &Rc<Scope>,
    ) -> R<Value> {
        self.function_value_ex(name, f, scope, false)
    }

    /// A method / accessor: named, but its name is not a binding inside its own body.
    pub(crate) fn method_value(
        &mut self,
        name: Option<Rc<str>>,
        f: &a::Function,
        scope: &Rc<Scope>,
    ) -> R<Value> {
        self.function_value_ex(name, f, scope, true)
    }

    /// A function declaration's value: its name is a binding of the enclosing scope only, so an assignment to it
    /// inside the body writes that outer binding (a function expression has its own immutable self binding).
    fn function_decl_value(
        &mut self,
        name: Rc<str>,
        f: &a::Function,
        scope: &Rc<Scope>,
    ) -> R<Value> {
        if let Some(def) = self.fn_cache.get(&(self.run_id, f.span.lo.0)).cloned() {
            return Ok(self.closure_from_def(def, scope));
        }
        let body = self.body_in(f.body.as_ref(), f.is_async, f.is_generator, false);
        Ok(self.make_function(
            Some(name),
            fn_pats(&f.params),
            body,
            false,
            f.is_async,
            f.is_generator,
            false,
            false,
            f.span.lo.0,
            f.span.hi.0,
            scope,
        ))
    }

    fn function_value_ex(
        &mut self,
        name: Option<Rc<str>>,
        f: &a::Function,
        scope: &Rc<Scope>,
        method: bool,
    ) -> R<Value> {
        if let Some(def) = self.fn_cache.get(&(self.run_id, f.span.lo.0)).cloned() {
            return Ok(self.closure_from_def(def, scope));
        }
        let body = self.body_in(f.body.as_ref(), f.is_async, f.is_generator, false);
        Ok(self.make_function(
            name,
            fn_pats(&f.params),
            body,
            false,
            f.is_async,
            f.is_generator,
            !method,
            method,
            f.span.lo.0,
            f.span.hi.0,
            scope,
        ))
    }

    /// A function expression's value (`Expr::Fn`; compiled closures call it too).
    fn fn_expr_value(&mut self, f: &a::FnExpr, scope: &Rc<Scope>) -> R<Value> {
        let name = f.ident.as_ref().map(|i| Rc::<str>::from(i.sym.as_ref()));
        self.function_value(name, &f.function, scope)
    }

    /// An arrow function's value (`Expr::Arrow`; compiled closures call it too).
    fn arrow_value(&mut self, f: &a::ArrowExpr, scope: &Rc<Scope>) -> R<Value> {
        if f.is_generator {
            return unsupported("generator");
        }
        if let Some(def) = self.fn_cache.get(&(self.run_id, f.span.lo.0)).cloned() {
            return Ok(self.closure_from_def(def, scope));
        }
        let body = match &*f.body {
            a::ArrowFunctionBody::FunctionBody(b) => self.body_in(Some(b), f.is_async, false, true),
            a::ArrowFunctionBody::Expr(e) => BodyIn::Eager(Body::Expr(e.clone())),
        };
        Ok(self.make_function(
            None,
            f.params.clone(),
            body,
            true,
            f.is_async,
            false,
            false,
            false,
            f.span.lo.0,
            f.span.hi.0,
            scope,
        ))
    }

    /// Declares the function declarations of `stmts` in `scope`.
    fn hoist_functions(&mut self, stmts: &[a::Stmt], scope: &Rc<Scope>) -> R<()> {
        for s in stmts {
            if let a::Stmt::Decl(a::Decl::Fn(f)) = s {
                let name = self.intern(&f.ident.sym);
                let func = self.function_decl_value(name.clone(), &f.function, scope)?;
                // a function declared at the top of a variable scope is var-like, not a lexical binding
                let origin = if scope.kind.get() & SK_VAR != 0 {
                    Origin::Decl
                } else {
                    Origin::Lexical
                };
                scope.declare_with(name, func, true, origin);
            }
        }
        Ok(())
    }

    /// Annex B.3.3: evaluating a block-level function declaration copies the block's binding to the `var` binding
    /// of the same name in the enclosing variable scope (when the declaration is eligible, see `hoist_info`).
    fn annexb_assign(&mut self, f: &a::FnDecl, block: &Rc<Scope>) -> R<()> {
        if block.strict.get()
            || !self
                .annexb_ok
                .contains(&(self.run_id, f.function.span.lo.0))
        {
            return Ok(());
        }
        let name = self.intern(&f.ident.sym);
        let Some(func) = block.vars.borrow().get(&name).map(|b| b.value.clone()) else {
            return Ok(());
        };
        let mut cur = block.parent.as_deref();
        while let Some(outer) = cur {
            // a context's var of this name is a property of its sandbox
            if let Some(sb) = outer
                .with
                .as_ref()
                .filter(|_| outer.kind.get() & SK_VMGLOBAL != 0)
            {
                let sb = sb.clone();
                if self.with_has(&sb, &name)? {
                    self.set_impl(&Value::Object(sb), &name, func, false)?;
                }
                return Ok(());
            }
            if outer.kind.get() & SK_VAR != 0 {
                if let Some(b) = outer.vars.borrow_mut().get_mut(&name) {
                    if b.mutable && b.origin != Origin::Lexical {
                        b.value = func;
                    }
                }
                return Ok(());
            }
            cur = outer.parent.as_deref();
        }
        Ok(())
    }

    /// The statements of a block-like body whose functions were hoisted into `scope` already (or are now):
    /// runs each, assigning Annex B var bindings as the function declarations are evaluated.
    fn exec_block_stmts(&mut self, stmts: &[a::Stmt], scope: &Rc<Scope>) -> R<()> {
        for s in stmts {
            if let a::Stmt::Decl(a::Decl::Fn(f)) = s {
                self.annexb_assign(f, scope)?;
            } else {
                self.exec(s, scope)?;
            }
        }
        Ok(())
    }

    /// Puts the `let`/`const`/class names of a statement list in their temporal dead zone (`Value::Hole`)
    /// until the declaration runs.
    fn declare_tdz(&mut self, stmts: &[a::Stmt], scope: &Rc<Scope>) {
        let first = stmts.iter().find_map(|s| match s {
            a::Stmt::Decl(a::Decl::Var(v)) if !matches!(v.kind, a::VarDeclKind::Var) => {
                Some(v.span.lo.0)
            }
            a::Stmt::Decl(a::Decl::Class(c)) => Some(c.class.span.lo.0),
            _ => None,
        });
        let Some(lo) = first else { return };
        let key = (self.run_id, lo);
        // the `using` lowering's declarations take their spans from a template text: they must not share a cache entry
        let synthetic = stmts.iter().any(|s| {
            matches!(s, a::Stmt::Decl(a::Decl::Var(v))
                if matches!(v.decls.first().map(|d| &d.name), Some(a::Pat::Ident(i)) if i.id.sym.starts_with("__thaw_us_")))
        });
        let names = match self.tdz_names.get(&key).filter(|_| !synthetic) {
            Some(n) => n.clone(),
            None => {
                let n: Rc<[Rc<str>]> = lexical_names(stmts).into();
                if !synthetic {
                    self.tdz_names.insert(key, n.clone());
                }
                n
            }
        };
        for n in names.iter() {
            scope.declare_rc(n.clone(), Value::Hole, true);
        }
    }

    /// The scope a `for` head's right-hand side (or a lexical `init`) is evaluated in: the head's own
    /// `let`/`const` names are in their TDZ there.
    fn head_tdz_scope(&mut self, head: &a::ForHead, scope: &Rc<Scope>) -> Rc<Scope> {
        let a::ForHead::VarDecl(v) = head else {
            return scope.clone();
        };
        if matches!(v.kind, a::VarDeclKind::Var) {
            return scope.clone();
        }
        let tdz = Scope::new(Some(scope.clone()));
        let mut names = Vec::new();
        for d in &v.decls {
            compile::pat_names(&d.name, &mut names);
        }
        for n in names {
            tdz.declare_rc(self.intern(&n), Value::Hole, true);
        }
        tdz
    }

    fn exec_stmts(&mut self, stmts: &[a::Stmt], scope: &Rc<Scope>) -> R<()> {
        self.declare_tdz(stmts, scope);
        self.hoist_functions(stmts, scope)?;
        for s in stmts {
            self.exec(s, scope)?;
        }
        Ok(())
    }

    fn exec_block(&mut self, stmts: &[a::Stmt], scope: &Rc<Scope>) -> R<()> {
        // A block that declares nothing lexically (`let`/`const`/class/function) needs no scope of its own.
        let lexical = stmts.iter().any(|s| match s {
            a::Stmt::Decl(a::Decl::Var(v)) => !matches!(v.kind, a::VarDeclKind::Var),
            a::Stmt::Decl(a::Decl::Class(_) | a::Decl::Fn(_)) => true,
            _ => false,
        });
        if !lexical {
            for s in stmts {
                self.exec(s, scope)?;
            }
            return Ok(());
        }
        let inner = Scope::new(Some(scope.clone()));
        self.declare_tdz(stmts, &inner);
        self.hoist_functions(stmts, &inner)?;
        self.exec_block_stmts(stmts, &inner)
    }

    #[inline(never)]
    fn exec_switch(&mut self, sw: &a::SwitchStmt, scope: &Rc<Scope>) -> R<()> {
        let d = self.eval(&sw.discriminant, scope)?;
        // UpdateEmpty(R, undefined): a switch that evaluates no value statement completes with undefined
        self.reset_completion();
        let inner = Scope::new(Some(scope.clone()));
        let mut matched = None;
        for (i, case) in sw.cases.iter().enumerate() {
            if let Some(t) = &case.test {
                let tv = self.eval(t, &inner)?;
                if strict_equals(&d, &tv) {
                    matched = Some(i);
                    break;
                }
            }
        }
        let start = matched.or_else(|| sw.cases.iter().position(|c| c.test.is_none()));
        if let Some(start) = start {
            for case in &sw.cases {
                self.hoist_functions(&case.cons, &inner)?;
            }
            for case in &sw.cases[start..] {
                match self.exec_block_stmts(&case.cons, &inner) {
                    Err(Ctl::Break(None)) => return Ok(()),
                    other => other?,
                }
            }
        }
        Ok(())
    }

    /// A `catch` clause body run with the thrown value `v`.
    #[inline(never)]
    fn exec_catch(&mut self, h: &a::CatchClause, v: &Value, scope: &Rc<Scope>) -> R<()> {
        let catch_scope = Scope::new(Some(scope.clone()));
        match &h.param {
            // B.3.5: a simple catch parameter is no lexical conflict for an Annex B var
            Some(a::Pat::Ident(id)) => {
                let name = self.intern(&id.id.sym);
                catch_scope.declare_with(name, v.clone(), true, Origin::Decl);
            }
            Some(p) => self.bind_pattern(p, v.clone(), &catch_scope, true)?,
            None => {}
        }
        // a pattern parameter's initializers must not see the block's own lexical names: the block gets its own scope
        if matches!(&h.param, Some(p) if !matches!(p, a::Pat::Ident(_))) {
            return self.exec_block(&h.body.stmts, &catch_scope);
        }
        self.hoist_functions(&h.body.stmts, &catch_scope)?;
        self.exec_block_stmts(&h.body.stmts, &catch_scope)
    }

    fn exec(&mut self, s: &a::Stmt, scope: &Rc<Scope>) -> R<()> {
        match s {
            a::Stmt::Expr(e) => {
                let v = self.eval(&e.expr, scope)?;
                self.note_completion(v);
                Ok(())
            }
            a::Stmt::Empty(_) | a::Stmt::Debugger(_) => Ok(()),
            a::Stmt::Block(b) => self.exec_block(&b.stmts, scope),
            a::Stmt::Decl(a::Decl::Fn(_)) => Ok(()), // hoisted
            a::Stmt::Decl(a::Decl::Var(v)) => self.exec_var(v, scope),
            a::Stmt::Decl(a::Decl::Class(c)) => {
                let v = self.eval_class(Some(&c.ident), &c.class, scope)?;
                let name = self.intern(&c.ident.sym);
                scope.declare_rc(name, v, true);
                Ok(())
            }
            a::Stmt::Decl(_) => unsupported("declaration kind"),
            a::Stmt::Return(r) => {
                let v = match &r.arg {
                    Some(e) => {
                        let v = self.eval(e, scope)?;
                        // `return expr;` of an async generator awaits the value (a bare `return;` does not)
                        let agen = self
                            .call_frames
                            .last()
                            .is_some_and(|(d, _, _)| d.is_async && d.is_gen);
                        if agen {
                            self.await_value(v)?
                        } else {
                            v
                        }
                    }
                    None => Value::Undefined,
                };
                Err(Ctl::Return(v))
            }
            a::Stmt::If(i) => {
                self.reset_completion();
                if self.eval(&i.test, scope)?.truthy() {
                    self.exec(&i.cons, scope)
                } else if let Some(alt) = &i.alt {
                    self.exec(alt, scope)
                } else {
                    Ok(())
                }
            }
            a::Stmt::Throw(t) => Err(Ctl::Throw(self.eval(&t.arg, scope)?)),
            a::Stmt::Break(b) => Err(Ctl::Break(b.label.as_ref().map(|l| l.sym.as_ref().into()))),
            a::Stmt::Continue(c) => Err(Ctl::Continue(
                c.label.as_ref().map(|l| l.sym.as_ref().into()),
            )),
            a::Stmt::Labeled(l) => {
                let label: Rc<str> = l.label.sym.as_ref().into();
                match self.exec_loop_labeled(&l.body, scope, Some(&label)) {
                    Err(Ctl::Break(Some(b))) if b == label => Ok(()),
                    other => other,
                }
            }
            a::Stmt::While(_)
            | a::Stmt::DoWhile(_)
            | a::Stmt::For(_)
            | a::Stmt::ForIn(_)
            | a::Stmt::ForOf(_) => {
                self.reset_completion();
                self.exec_loop_labeled(s, scope, None)
            }
            a::Stmt::Switch(sw) => self.exec_switch(sw, scope),
            a::Stmt::Try(t) => {
                // UpdateEmpty(C, undefined): a try/catch statement with no value of its own completes `undefined`;
                // the try/finally a `using` declaration lowers to is not a statement of the source and keeps the value
                let using = is_using_lowering(t);
                if !using {
                    self.reset_completion();
                }
                let mut result = self.exec_block(&t.block.stmts, scope);
                // a `node:vm` timeout cannot be caught by the script
                if let (Err(Ctl::Throw(v)), Some(h), false) = (&result, &t.handler, self.dl_hit) {
                    if !using {
                        self.reset_completion();
                    }
                    result = self.exec_catch(h, v, scope);
                }
                if let Some(f) = &t.finalizer {
                    // a normally completing finally block leaves the try/catch value as the completion value
                    let kept = self.current_completion();
                    self.reset_completion();
                    self.exec_block(&f.stmts, scope)?; // an abrupt finalizer overrides, as in JS
                    self.note_completion(kept);
                }
                result
            }
            a::Stmt::With(w) => {
                let o = match self.eval(&w.obj, scope)? {
                    Value::Object(o) => o,
                    Value::Undefined | Value::Null | Value::Hole => {
                        return self.throw_error(
                            "TypeError",
                            "Cannot convert undefined or null to object",
                        );
                    }
                    prim => self.box_primitive(prim),
                };
                self.reset_completion();
                self.exec(&w.body, &Scope::new_with(scope.clone(), o))
            }
        }
    }

    /// The `with` object that binds `name` for a reference resolved from `scope`, when one is found before any
    /// declared binding.
    fn resolve_with_binding(&mut self, scope: &Rc<Scope>, name: &str) -> R<Option<Obj>> {
        let bit = name_bit(name);
        let mut cur: Option<&Scope> = Some(scope);
        while let Some(s) = cur {
            if s.mask.get() & bit != 0 {
                if let Some(o) = &s.with {
                    if self.with_has(o, name)? {
                        return Ok(Some(o.clone()));
                    }
                } else if s.vars.borrow().contains_key(name) {
                    return Ok(None);
                }
            }
            cur = s.parent.as_deref();
        }
        Ok(None)
    }

    fn exec_var(&mut self, v: &a::VarDecl, scope: &Rc<Scope>) -> R<()> {
        let is_var = matches!(v.kind, a::VarDeclKind::Var);
        let mutable = !matches!(v.kind, a::VarDeclKind::Const);
        for d in &v.decls {
            // `var x = init` resolves `x` before `init` runs: a `with` object that has it keeps the write
            let with_target = match (&d.name, &d.init) {
                (a::Pat::Ident(id), Some(_)) if is_var && scope.in_with => {
                    self.resolve_with_binding(scope, &id.id.sym)?
                }
                _ => None,
            };
            let value = match &d.init {
                Some(e) => {
                    if let a::Pat::Ident(id) = &d.name {
                        hint_class_name(self, e, &id.id.sym);
                    }
                    self.eval(e, scope)?
                }
                None if is_var => continue, // hoisted already
                None => Value::Undefined,
            };
            if let (Some(e), a::Pat::Ident(id)) = (&d.init, &d.name) {
                name_if_anonymous_def(e, &value, &id.id.sym);
            }
            match &d.name {
                a::Pat::Ident(id) if !is_var => {
                    let name = self.intern(&id.id.sym);
                    scope.declare_rc(name, value, mutable);
                }
                a::Pat::Ident(id) if with_target.is_some() => {
                    let o = Value::Object(with_target.expect("checked"));
                    self.set_impl(&o, &id.id.sym, value, scope.strict.get())?
                }
                a::Pat::Ident(id) => {
                    self.assign_var(scope, &id.id.sym, value, scope.strict.get())?
                }
                pat if is_var => self.bind_pattern(pat, value, scope, false)?,
                pat => self.bind_lexical_pattern(pat, value, scope, mutable)?,
            }
        }
        Ok(())
    }

    /// A key deleted by the loop body before it is visited is skipped (a proxy is not asked again).
    pub(crate) fn for_in_still_present(&mut self, target: &Value, key: &str) -> R<bool> {
        match target {
            Value::Object(o) if !matches!(&*o.kind.borrow(), Kind::Proxy(_) | Kind::Global) => {
                self.has_property(target, key)
            }
            _ => Ok(true),
        }
    }

    /// The names a `for-in` visits: own enumerable keys, then inherited enumerable ones (shadowed names once).
    pub(crate) fn for_in_keys(&mut self, target: &Value) -> R<Vec<Rc<str>>> {
        // a proxy's (or module namespace's) ownKeys / getOwnPropertyDescriptor traps may throw: that propagates
        let mut keys = self.own_keys_checked(target)?;
        if let Value::Object(o) = target {
            // a name an object on the chain owns (enumerable or not) shadows the same name further up
            let mut seen: std::collections::HashSet<Rc<str>> = keys.iter().cloned().collect();
            seen.extend(o.raw_props.borrow().iter().map(|p| p.key.clone()));
            let mut cur = o.proto.borrow().clone();
            while let Some(c) = cur {
                for p in c.raw_props.borrow().iter() {
                    if seen.insert(p.key.clone()) && p.enumerable {
                        keys.push(p.key.clone());
                    }
                }
                cur = c.proto.borrow().clone();
            }
        }
        Ok(keys)
    }

    /// `let`/`const` pattern: the names are declared, and the `const` ones are then frozen.
    fn bind_lexical_pattern(
        &mut self,
        pat: &a::Pat,
        value: Value,
        scope: &Rc<Scope>,
        mutable: bool,
    ) -> R<()> {
        self.bind_pattern(pat, value, scope, true)?;
        if !mutable {
            let mut names = Vec::new();
            compile::pat_names(pat, &mut names);
            let mut vars = scope.vars.borrow_mut();
            for n in &names {
                if let Some(b) = vars.get_mut(n) {
                    b.mutable = false;
                }
            }
        }
        Ok(())
    }

    /// Runs a loop (or a labeled statement) handling `break`/`continue` for `label`.
    fn exec_loop_labeled(
        &mut self,
        s: &a::Stmt,
        scope: &Rc<Scope>,
        label: Option<&Rc<str>>,
    ) -> R<()> {
        // Returns Ok(true) when the loop must stop (break), Ok(false) to go on.
        let step = |r: R<()>| -> R<bool> {
            match r {
                Ok(()) => Ok(false),
                Err(Ctl::Break(None)) => Ok(true),
                Err(Ctl::Continue(None)) => Ok(false),
                Err(Ctl::Continue(Some(l))) if label == Some(&l) => Ok(false),
                Err(e) => Err(e),
            }
        };
        match s {
            a::Stmt::While(w) => {
                while self.eval(&w.test, scope)?.truthy() {
                    self.check_deadline()?;
                    if step(self.exec(&w.body, scope))? {
                        break;
                    }
                }
                Ok(())
            }
            a::Stmt::DoWhile(w) => {
                loop {
                    self.check_deadline()?;
                    if step(self.exec(&w.body, scope))? || !self.eval(&w.test, scope)?.truthy() {
                        break;
                    }
                }
                Ok(())
            }
            a::Stmt::For(f) => {
                let key = (self.run_id, f.span.lo.0);
                let captures = match self.loop_captures.get(&key) {
                    Some(c) => *c,
                    None => {
                        #[derive(Default)]
                        struct Closures(bool);
                        impl Visit for Closures {
                            fn visit_function(&mut self, _: &a::Function) {
                                self.0 = true;
                            }
                            fn visit_arrow_expr(&mut self, _: &a::ArrowExpr) {
                                self.0 = true;
                            }
                            fn visit_class(&mut self, _: &a::Class) {
                                self.0 = true;
                            }
                            // a direct eval can create a closure over the loop's bindings
                            fn visit_call_expr(&mut self, n: &a::CallExpr) {
                                if let a::Callee::Expr(callee) = &n.callee {
                                    self.0 |= is_direct_eval(callee);
                                }
                                n.visit_children_with(self);
                            }
                        }
                        let mut finder = Closures::default();
                        f.visit_with(&mut finder);
                        self.loop_captures.insert(key, finder.0);
                        finder.0
                    }
                };
                let mut cur = Scope::new(Some(scope.clone()));
                match &f.init {
                    Some(a::VarDeclOrExpr::VarDecl(v)) => {
                        if !matches!(v.kind, a::VarDeclKind::Var) {
                            let mut names = Vec::new();
                            for d in &v.decls {
                                compile::pat_names(&d.name, &mut names);
                            }
                            for n in names {
                                cur.declare_rc(self.intern(&n), Value::Hole, true);
                            }
                        }
                        self.exec_var(v, &cur)?
                    }
                    Some(a::VarDeclOrExpr::Expr(e)) => {
                        self.eval(e, &cur)?;
                    }
                    None => {}
                }
                // CreatePerIterationEnvironment also runs once before the first test: closures made in the
                // initializer keep the initial bindings
                if captures {
                    cur = cur.copy_of(scope.clone());
                }
                loop {
                    self.check_deadline()?;
                    if let Some(t) = &f.test {
                        if !self.eval(t, &cur)?.truthy() {
                            break;
                        }
                    }
                    if step(self.exec(&f.body, &cur))? {
                        break;
                    }
                    // fresh per-iteration copy of the loop bindings, so closures capture each iteration
                    // (only observable when the loop creates a closure)
                    if captures {
                        cur = cur.copy_of(scope.clone());
                    }
                    if let Some(u) = &f.update {
                        self.eval(u, &cur)?;
                    }
                }
                Ok(())
            }
            a::Stmt::ForOf(f) => {
                let head_scope = self.head_tdz_scope(&f.left, scope);
                let iterable = self.eval(&f.right, &head_scope)?;
                if f.is_await {
                    if let Some((iterator, next)) = self.get_async_iterator(&iterable)? {
                        loop {
                            self.check_deadline()?;
                            let result = self.call(&next, &iterator, &[])?;
                            let result = self.await_value(result)?;
                            if !matches!(result, Value::Object(_)) {
                                return self
                                    .throw_error("TypeError", "Iterator result is not an object");
                            }
                            if self.get(&result, "done")?.truthy() {
                                break;
                            }
                            let item = self.get(&result, "value")?;
                            let iter = Scope::new(Some(scope.clone()));
                            let outcome = match self.bind_for_head(&f.left, item, &iter) {
                                Ok(()) => step(self.exec(&f.body, &iter)),
                                Err(e) => Err(e),
                            };
                            match outcome {
                                Ok(false) => {}
                                Ok(true) | Err(_) => {
                                    let early = outcome;
                                    // AsyncIteratorClose: an error of the close replaces a break/return, not a throw
                                    let closed = self.async_iterator_close(&iterator);
                                    if !matches!(&early, Err(Ctl::Throw(_))) {
                                        closed?;
                                    }
                                    early?;
                                    break;
                                }
                            }
                        }
                        return Ok(());
                    }
                }
                if let Some(mut items) = self.iter_items_live(&iterable) {
                    let mut broke = false;
                    while let Some(item) = items.next(self) {
                        self.check_deadline()?;
                        let item = if f.is_await {
                            self.async_from_sync_value(item)?
                        } else {
                            item
                        };
                        let iter = Scope::new(Some(scope.clone()));
                        self.bind_for_head(&f.left, item, &iter)?;
                        if step(self.exec(&f.body, &iter))? {
                            broke = true;
                            break;
                        }
                    }
                    // the exhausted iterator's final `{ done: true }` result is awaited too
                    if f.is_await && !broke {
                        self.async_from_sync_value(Value::Undefined)?;
                    }
                    return Ok(());
                }
                // a user-defined iterable or a generator: pulled one value at a time, closed on early exit
                let Some((iterator, next)) = self.get_iterator(&iterable)? else {
                    return self.throw_error("TypeError", "value is not iterable");
                };
                loop {
                    self.check_deadline()?;
                    let result = self.call(&next, &iterator, &[])?;
                    if !matches!(result, Value::Object(_)) || is_symbol_object(&result) {
                        return self.throw_error("TypeError", "Iterator result is not an object");
                    }
                    if self.get(&result, "done")?.truthy() {
                        if f.is_await {
                            let v = self.get(&result, "value")?;
                            self.async_from_sync_value(v)?;
                        }
                        break;
                    }
                    let item = self.get(&result, "value")?;
                    let item = if f.is_await {
                        // AsyncFromSyncIterator: a rejected value closes the sync iterator
                        match self.async_from_sync_value(item) {
                            Ok(v) => v,
                            Err(e) => {
                                let _ = self.iterator_close(&iterator, true);
                                return Err(e);
                            }
                        }
                    } else {
                        item
                    };
                    let iter = Scope::new(Some(scope.clone()));
                    let outcome = match self.bind_for_head(&f.left, item, &iter) {
                        Ok(()) => step(self.exec(&f.body, &iter)),
                        Err(e) => Err(e),
                    };
                    match outcome {
                        Ok(false) => {}
                        // `break`: a normal completion, so `return()` errors and a non-object result surface
                        Ok(true) => {
                            self.iterator_close(&iterator, false)?;
                            break;
                        }
                        Err(e) => {
                            // a throw completion keeps its error; return/continue-outer propagate `return()`'s
                            let is_throw = matches!(e, Ctl::Throw(_));
                            self.iterator_close(&iterator, is_throw)?;
                            return Err(e);
                        }
                    }
                }
                Ok(())
            }
            a::Stmt::ForIn(f) => {
                // Annex B: `for (var a = init in obj)` evaluates and assigns the initializer first
                if let a::ForHead::VarDecl(v) = &f.left {
                    if let (a::VarDeclKind::Var, [d]) = (&v.kind, v.decls.as_slice()) {
                        if let Some(init) = &d.init {
                            let value = self.eval(init, scope)?;
                            self.bind_pattern(&d.name, value, scope, false)?;
                        }
                    }
                }
                let head_scope = self.head_tdz_scope(&f.left, scope);
                let target = self.eval(&f.right, &head_scope)?;
                let keys = self.for_in_keys(&target)?;
                for key in keys {
                    self.check_deadline()?;
                    if !self.for_in_still_present(&target, &key)? {
                        continue;
                    }
                    let iter = Scope::new(Some(scope.clone()));
                    self.bind_for_head(&f.left, Value::Str(key.into()), &iter)?;
                    if step(self.exec(&f.body, &iter))? {
                        break;
                    }
                }
                Ok(())
            }
            other => self.exec(other, scope),
        }
    }

    fn bind_for_head(&mut self, head: &a::ForHead, value: Value, scope: &Rc<Scope>) -> R<()> {
        match head {
            a::ForHead::VarDecl(v) => match v.decls.first().map(|d| &d.name) {
                Some(p) if matches!(v.kind, a::VarDeclKind::Var) => {
                    self.bind_pattern(p, value, scope, false)
                }
                Some(p) => self.bind_lexical_pattern(
                    p,
                    value,
                    scope,
                    !matches!(v.kind, a::VarDeclKind::Const),
                ),
                None => unsupported("for-head"),
            },
            a::ForHead::Pat(p) => self.bind_pattern(p, value, scope, false),
            _ => unsupported("for-head"),
        }
    }

    // ----- expressions -----

    fn eval_args(&mut self, args: &[a::ExprOrSpread], scope: &Rc<Scope>) -> R<Vec<Value>> {
        let mut out = Vec::with_capacity(args.len());
        for arg in args {
            let v = self.eval(&arg.expr, scope)?;
            if arg.spread.is_some() {
                match self.iter_protocol(&v)? {
                    Some(items) => out.extend(items),
                    None => {
                        return self.throw_error(
                            "TypeError",
                            "Spread syntax requires ...iterable[Symbol.iterator] to be a function",
                        )
                    }
                }
            } else {
                out.push(v);
            }
        }
        Ok(out)
    }

    fn member_key<'a>(&mut self, prop: &'a a::MemberProp, scope: &Rc<Scope>) -> R<Key<'a>> {
        match prop {
            // `obj.name`: the name is borrowed from the syntax tree, no allocation per access
            a::MemberProp::Ident(i) => Ok(Key::Borrowed(&i.sym)),
            a::MemberProp::Computed(c) => {
                let v = self.eval(&c.expr, scope)?;
                Ok(Key::Owned(self.prop_key(&v)?))
            }
            a::MemberProp::PrivateName(p) => Ok(Key::Owned(self.private_key(&p.name, scope))),
        }
    }

    fn eval(&mut self, e: &a::Expr, scope: &Rc<Scope>) -> R<Value> {
        match e {
            a::Expr::Lit(l) => Ok(match l {
                a::Lit::Num(n) => Value::Number(n.value),
                a::Lit::Str(s) => Value::Str(builtins::wtf8_to_str(&s.value).into()),
                a::Lit::Bool(b) => Value::Bool(b.value),
                a::Lit::Null(_) => Value::Null,
                a::Lit::Regex(r) => {
                    return self.new_regexp(&builtins::from_source(&r.exp), &r.flags)
                }
                a::Lit::BigInt(b) => return Ok(bigint::big((*b.value).clone())),
                _ => return unsupported("bigint"),
            }),
            a::Expr::Ident(i) => self.eval_ident(i, scope),
            a::Expr::This(_) => self.this_checked(scope),
            a::Expr::Paren(p) => self.eval(&p.expr, scope),
            a::Expr::Seq(s) => {
                let mut last = Value::Undefined;
                for e in &s.exprs {
                    last = self.eval(e, scope)?;
                }
                Ok(last)
            }
            a::Expr::Tpl(t) => {
                let mut s = String::new();
                for (i, q) in t.quasis.iter().enumerate() {
                    builtins::push_joined(
                        &mut s,
                        &q.cooked
                            .as_ref()
                            .map(builtins::wtf8_to_str)
                            .unwrap_or_default(),
                    );
                    if let Some(e) = t.exprs.get(i) {
                        let v = self.eval(e, scope)?;
                        self.reject_symbol_operand(&v)?;
                        let text = self.try_to_str(&v)?;
                        builtins::push_joined(&mut s, &text);
                    }
                }
                Ok(Value::Str(s.into()))
            }
            a::Expr::Array(arr) => {
                let mut items = Vec::new();
                for el in &arr.elems {
                    match el {
                        Some(el) if el.spread.is_some() => {
                            let v = self.eval(&el.expr, scope)?;
                            match self.iter_protocol(&v)? {
                                Some(vals) => items.extend(vals),
                                None => {
                                    return self.throw_error("TypeError", "value is not iterable")
                                }
                            }
                        }
                        Some(el) => items.push(self.eval(&el.expr, scope)?),
                        None => items.push(Value::Hole),
                    }
                }
                Ok(self.array(items))
            }
            a::Expr::Object(o) => {
                let obj = self.plain_with_capacity(
                    o.props
                        .iter()
                        .filter(|p| matches!(p, a::PropOrSpread::Prop(_)))
                        .count(),
                );
                for p in &o.props {
                    match p {
                        a::PropOrSpread::Spread(sp) => {
                            let src = self.eval(&sp.expr, scope)?;
                            self.copy_data_properties(&obj, &src, &[])?;
                        }
                        a::PropOrSpread::Prop(p) => match &**p {
                            a::Prop::KeyValue(kv) => {
                                let k = self.prop_name(&kv.key, scope)?;
                                let key_name = self.fn_name_of_key(&k);
                                hint_class_name(self, &kv.value, &key_name);
                                let v = self.eval(&kv.value, scope)?;
                                // `__proto__: v` (identifier or string key, not computed) sets the prototype
                                // when `v` is an object or null, and is otherwise ignored; it never creates a key
                                if literal_proto_entry(&obj, &kv.key, &k, &v) {
                                    continue;
                                }
                                if is_anonymous_fn_def(&kv.value) {
                                    name_anonymous_fn(&v, &self.fn_name_of_key(&k));
                                }
                                put_rc(&obj, &k, v);
                            }
                            a::Prop::Shorthand(i) => {
                                let v = self.eval(&a::Expr::Ident(i.clone()), scope)?;
                                put(&obj, &i.sym, v);
                            }
                            a::Prop::Method(m) => {
                                let k = self.prop_name(&m.key, scope)?;
                                let name = self.fn_name_of_key(&k);
                                let home = self.method_home_scope(&m.function, &obj, scope);
                                let f = self.method_value(Some(name), &m.function, &home)?;
                                put(&obj, &k, f);
                            }
                            a::Prop::Getter(g) => {
                                let k = self.prop_name(&g.key, scope)?;
                                let name = self.fn_name_of_key(&k);
                                let home = self.method_home_scope(&g.function, &obj, scope);
                                let f = self.method_value(
                                    Some(format!("get {name}").into()),
                                    &g.function,
                                    &home,
                                )?;
                                define_accessor(&obj, &k, Some(f), None, true);
                            }
                            a::Prop::Setter(s) => {
                                let k = self.prop_name(&s.key, scope)?;
                                let name = self.fn_name_of_key(&k);
                                let home = self.method_home_scope(&s.function, &obj, scope);
                                let f = self.method_value(
                                    Some(format!("set {name}").into()),
                                    &s.function,
                                    &home,
                                )?;
                                define_accessor(&obj, &k, None, Some(f), true);
                            }
                            a::Prop::Assign(_) => return unsupported("shorthand default"),
                        },
                    }
                }
                Ok(Value::Object(obj))
            }
            a::Expr::Fn(f) => self.fn_expr_value(f, scope),
            a::Expr::Arrow(f) => self.arrow_value(f, scope),
            a::Expr::Member(m) => {
                let obj = self.eval(&m.obj, scope)?;
                match self.member_loc(obj, &m.prop, scope)? {
                    Loc::Index(obj, i) => self.get_index(&obj, i),
                    Loc::Prop(obj, key) => self.get(&obj, &key),
                    _ => unreachable!(),
                }
            }
            a::Expr::Call(c) => {
                let a::Callee::Expr(callee) = &c.callee else {
                    if matches!(c.callee, a::Callee::Super(_)) {
                        let args = self.eval_args(&c.args, scope)?;
                        return self.super_call(&args, scope);
                    }
                    // `import(spec)` calls the in-scope `__thaw_esm_import` hook with the evaluated
                    // arguments unchanged. A bundle factory has no such binding, but its `requireAsync`
                    // parameter is that module's import(): it returns a promise and never throws (host.rs).
                    // Without either binding (a plain script) it stays unsupported.
                    let Some(hook) = self
                        .lookup(scope, "__thaw_esm_import")
                        .or_else(|| self.lookup(scope, "requireAsync"))
                    else {
                        return unsupported("import()");
                    };
                    let mut args = self.eval_args(&c.args, scope)?;
                    // `import.source(spec)`: the loader rejects it (a source text module has no source phase)
                    if let a::Callee::Import(imp) = &c.callee {
                        if matches!(imp.phase, a::ImportPhase::Source | a::ImportPhase::Defer) {
                            args.resize(2, Value::Undefined);
                            args.push(Value::Undefined);
                            args.push(Value::str(if matches!(imp.phase, a::ImportPhase::Defer) {
                                "defer"
                            } else {
                                "source"
                            }));
                        }
                    }
                    return self.call(&hook, &Value::Undefined, &args);
                };
                // `(a.b)()` and `(a?.b)()` keep `a` as `this`: parentheses do not change a reference
                let target = reference_callee(callee);
                let (f, this) = match target {
                    a::Expr::SuperProp(_) => (self.eval(target, scope)?, self.this_checked(scope)?),
                    a::Expr::Member(m) => {
                        let obj = self.eval(&m.obj, scope)?;
                        let key = self.member_key(&m.prop, scope)?;
                        (self.get(&obj, &key)?, obj)
                    }
                    a::Expr::OptChain(oc) => {
                        let a::OptChainBase::Member(m) = &*oc.base else {
                            unreachable!("checked above")
                        };
                        match self.eval_chain_part(&m.obj, scope)? {
                            Some(obj)
                                if !(oc.optional
                                    && matches!(obj, Value::Undefined | Value::Null)) =>
                            {
                                let key = self.member_key(&m.prop, scope)?;
                                (self.get(&obj, &key)?, obj)
                            }
                            _ => (Value::Undefined, Value::Undefined),
                        }
                    }
                    a::Expr::Ident(i) if scope.in_with => match self.with_ref_get(scope, &i.sym)? {
                        Some((f, base)) => (f, base.map_or(Value::Undefined, Value::Object)),
                        None => {
                            return self.throw_error(
                                "ReferenceError",
                                &format!("{} is not defined", &*i.sym),
                            );
                        }
                    },
                    other => (self.eval(other, scope)?, Value::Undefined),
                };
                let args = self.eval_args(&c.args, scope)?;
                if !f.is_callable() {
                    return self.throw_error(
                        "TypeError",
                        &format!("{} is not a function", expr_text(callee)),
                    );
                }
                if is_direct_eval(callee) && self.is_intrinsic_eval(&f) {
                    return match args.first() {
                        None => Ok(Value::Undefined),
                        Some(Value::Str(_)) => {
                            let src = self.to_str(&args[0]);
                            self.direct_eval(&src, scope)
                        }
                        Some(other) => Ok(other.clone()),
                    };
                }
                self.call(&f, &this, &args)
            }
            a::Expr::New(n) => {
                let f = self.eval(&n.callee, scope)?;
                let args = match &n.args {
                    Some(args) => self.eval_args(args, scope)?,
                    None => Vec::new(),
                };
                if !f.is_constructor() {
                    return self.throw_error(
                        "TypeError",
                        &format!("{} is not a constructor", expr_text(&n.callee)),
                    );
                }
                self.construct(&f, &args)
            }
            a::Expr::Cond(c) => {
                if self.eval(&c.test, scope)?.truthy() {
                    self.eval(&c.cons, scope)
                } else {
                    self.eval(&c.alt, scope)
                }
            }
            a::Expr::Unary(u) => self.eval_unary(u, scope),
            a::Expr::Update(u) => {
                if let a::Expr::Ident(i) = &*u.arg {
                    let inc = matches!(u.op, a::UpdateOp::PlusPlus);
                    // a global write is published (`assign_var`), so the in-place path leaves it to the generic one
                    let fast = if self.global_write_publishes(&i.sym) {
                        None
                    } else {
                        with_binding_mut(scope, &i.sym, |b| {
                            if !b.mutable {
                                return None;
                            }
                            let Value::Number(old) = b.value else {
                                return None;
                            };
                            let new = if inc { old + 1.0 } else { old - 1.0 };
                            b.value = Value::Number(new);
                            Some(if u.prefix { new } else { old })
                        })
                    };
                    if let Some(v) = fast {
                        return Ok(Value::Number(v));
                    }
                }
                // an identifier reference is resolved once (a `with` object's unscopables run once, and the write
                // goes to the binding the read found)
                let id_ref = match &*u.arg {
                    a::Expr::Ident(i) => Some((self.resolve_ref(scope, &i.sym)?, i)),
                    _ => None,
                };
                let loc = match &id_ref {
                    Some(_) => None,
                    None => Some(self.loc_of(&u.arg, scope)?),
                };
                let raw = match (&id_ref, &loc) {
                    (Some((r, i)), _) => self.get_ref(r, i, scope)?,
                    (None, Some(l)) => self.read_loc(l, scope)?,
                    _ => unreachable!(),
                };
                // ToNumeric(oldValue): an object operand goes through ToPrimitive and its errors propagate
                let old = self.numeric_operand(&raw)?;
                let new = if let Value::BigInt(b) = &old {
                    let one = num_bigint::BigInt::from(1);
                    bigint::big(if matches!(u.op, a::UpdateOp::PlusPlus) {
                        &**b + one
                    } else {
                        &**b - one
                    })
                } else {
                    let n = self.num(&old);
                    Value::Number(if matches!(u.op, a::UpdateOp::PlusPlus) {
                        n + 1.0
                    } else {
                        n - 1.0
                    })
                };
                match (&id_ref, &loc) {
                    (Some((r, i)), _) => self.put_ref(r, i, new.clone(), scope)?,
                    (None, Some(l)) => self.write_loc(l, new.clone(), scope)?,
                    _ => unreachable!(),
                }
                Ok(if u.prefix { new } else { old })
            }
            a::Expr::Bin(b) => match b.op {
                a::BinaryOp::LogicalAnd => {
                    let l = self.eval(&b.left, scope)?;
                    if l.truthy() {
                        self.eval(&b.right, scope)
                    } else {
                        Ok(l)
                    }
                }
                a::BinaryOp::LogicalOr => {
                    let l = self.eval(&b.left, scope)?;
                    if l.truthy() {
                        Ok(l)
                    } else {
                        self.eval(&b.right, scope)
                    }
                }
                a::BinaryOp::NullishCoalescing => {
                    let l = self.eval(&b.left, scope)?;
                    if matches!(l, Value::Undefined | Value::Null) {
                        self.eval(&b.right, scope)
                    } else {
                        Ok(l)
                    }
                }
                a::BinaryOp::In if matches!(&*b.left, a::Expr::PrivateName(_)) => {
                    let a::Expr::PrivateName(p) = &*b.left else {
                        unreachable!()
                    };
                    let key = self.private_key(&p.name, scope);
                    match self.eval(&b.right, scope)? {
                        Value::Object(o) => Ok(Value::Bool(find_own(&o, &key).is_some())),
                        _ => self.throw_error("TypeError", "Cannot use 'in' operator to search for a private field in a non-object"),
                    }
                }
                op => {
                    let l = self.eval(&b.left, scope)?;
                    let r = self.eval(&b.right, scope)?;
                    if let (Value::Number(x), Value::Number(y)) = (&l, &r) {
                        if let Some(v) = number_binop(op, *x, *y) {
                            return Ok(v);
                        }
                    }
                    self.binary(op, &l, &r)
                }
            },
            a::Expr::Assign(asg) => self.eval_assign(asg, scope),
            a::Expr::Class(c) => self.eval_class(c.ident.as_ref(), &c.class, scope),
            a::Expr::OptChain(oc) => Ok(self.eval_opt(oc, scope)?.unwrap_or(Value::Undefined)),
            a::Expr::SuperProp(sp) => {
                let loc = self.super_loc(sp, scope)?;
                self.read_loc(&loc, scope)
            }
            a::Expr::TaggedTpl(t) => {
                let (f, this) = match &*t.tag {
                    a::Expr::Member(m) => {
                        let obj = self.eval(&m.obj, scope)?;
                        let key = self.member_key(&m.prop, scope)?;
                        (self.get(&obj, &key)?, obj)
                    }
                    other => (self.eval(other, scope)?, Value::Undefined),
                };
                // one frozen strings array per call site (its identity is observable)
                let site = (self.run_id, t.tpl.span.lo.0);
                let strings = match self.tpl_cache.get(&site) {
                    Some(s) => s.clone(),
                    None => {
                        let cooked = t
                            .tpl
                            .quasis
                            .iter()
                            .map(|q| match q.cooked.as_ref() {
                                Some(c) => Value::Str(builtins::wtf8_to_str(c).into()),
                                None => Value::Undefined,
                            })
                            .collect();
                        let raw = t
                            .tpl
                            .quasis
                            .iter()
                            .map(|q| {
                                Value::str(
                                    &builtins::from_source(&builtins::from_scalar(&q.raw))
                                        .replace("\r\n", "\n")
                                        .replace('\r', "\n"),
                                )
                            })
                            .collect();
                        let strings = self.array(cooked);
                        if let Value::Object(o) = &strings {
                            let raw = self.array(raw);
                            put_hidden(o, "raw", raw.clone());
                            if let Value::Object(r) = &raw {
                                crate::builtins::freeze_obj(r);
                            }
                            crate::builtins::freeze_obj(o);
                        }
                        self.tpl_cache.insert(site, strings.clone());
                        strings
                    }
                };
                let mut args = vec![strings];
                for e in &t.tpl.exprs {
                    args.push(self.eval(e, scope)?);
                }
                if !f.is_callable() {
                    return self.throw_error(
                        "TypeError",
                        &format!("{} is not a function", expr_text(&t.tag)),
                    );
                }
                self.call(&f, &this, &args)
            }
            a::Expr::MetaProp(m) if matches!(m.kind, a::MetaPropKind::NewTarget) => {
                Ok(self.lookup(scope, "%newtarget").unwrap_or(Value::Undefined))
            }
            // `import.meta` reads the in-scope `__thaw_esm_meta` binding; without it, unsupported.
            a::Expr::MetaProp(_) => match self.lookup(scope, "__thaw_esm_meta") {
                Some(meta) => Ok(meta),
                None => unsupported("import.meta"),
            },
            a::Expr::Yield(y) => {
                let v = match &y.arg {
                    Some(e) => self.eval(e, scope)?,
                    None => Value::Undefined,
                };
                if y.delegate {
                    self.yield_star(v)
                } else {
                    self.yield_value(v)
                }
            }
            a::Expr::Await(e) => {
                let v = self.eval(&e.arg, scope)?;
                self.await_value(v)
            }
            _ => unsupported("expression"),
        }
    }

    pub(crate) fn prop_name(&mut self, key: &a::PropName, scope: &Rc<Scope>) -> R<Rc<str>> {
        Ok(match key {
            a::PropName::Ident(i) => intern_key(i.sym.as_ref()),
            a::PropName::Str(s) => intern_key(&builtins::wtf8_to_str(&s.value)),
            a::PropName::Num(n) => intern_key(&number_to_string(n.value)),
            a::PropName::BigInt(b) => b.value.to_string().into(),
            a::PropName::Computed(c) => {
                let v = self.eval(&c.expr, scope)?;
                self.prop_key(&v)?
            }
        })
    }

    fn eval_unary(&mut self, u: &a::UnaryExpr, scope: &Rc<Scope>) -> R<Value> {
        match u.op {
            a::UnaryOp::TypeOf => {
                // typeof of an undeclared identifier must not throw
                let mut arg = &*u.arg;
                while let a::Expr::Paren(p) = arg {
                    arg = &p.expr;
                }
                let v = match arg {
                    a::Expr::Ident(i) if scope.in_with => self
                        .with_ref_get(scope, &i.sym)?
                        .map_or(Value::Undefined, |(v, _)| v),
                    a::Expr::Ident(i) => match self.lookup_ident(scope, i) {
                        // a `let`/`const` in its TDZ: `typeof` throws too
                        Some(Value::Hole) => {
                            return self.throw_error(
                                "ReferenceError",
                                &format!("Cannot access '{}' before initialization", &*i.sym),
                            )
                        }
                        Some(v) => v,
                        None if self.strict_script_slot(&i.sym).is_some() => {
                            self.eval_ident(i, scope)?
                        }
                        // a property of the global object itself (an accessor): its getter runs once
                        None => match self.global_own_slot(&i.sym) {
                            Some(Slot::Data(v)) => v,
                            Some(Slot::Accessor { get: Some(g), .. }) => {
                                let this = Value::Object(self.global_object.clone());
                                self.call(&g, &this, &[])?
                            }
                            _ => Value::Undefined,
                        },
                    },
                    other => self.eval(other, scope)?,
                };
                Ok(Value::str(match &v {
                    Value::Undefined | Value::Hole => "undefined",
                    Value::Null => "object",
                    Value::Bool(_) => "boolean",
                    Value::Number(_) => "number",
                    Value::Str(_) => "string",
                    Value::BigInt(_) => "bigint",
                    Value::Object(_) if v.is_callable() => "function",
                    Value::Object(o) if matches!(&*o.kind.borrow(), Kind::Symbol { .. }) => {
                        "symbol"
                    }
                    Value::Object(_) => "object",
                }))
            }
            a::UnaryOp::Delete => match unparen(&u.arg) {
                a::Expr::Member(m) => {
                    let obj = self.eval(&m.obj, scope)?;
                    let key = self.member_key(&m.prop, scope)?;
                    self.require_object_coercible(&obj)?;
                    if let Value::Object(o) = obj {
                        let deleted = crate::reflect::delete_own(self, &o, &key)?;
                        if !deleted {
                            if !matches!(&*o.kind.borrow(), Kind::Proxy(_)) {
                                self.refuse_delete(scope.strict.get(), &o, &key)?;
                            } else if scope.strict.get() {
                                return self.throw_error(
                                    "TypeError",
                                    &format!("'deleteProperty' on proxy: trap returned falsish for property '{}'", &*key),
                                );
                            }
                        }
                        return Ok(Value::Bool(deleted));
                    }
                    Ok(Value::Bool(true))
                }
                a::Expr::Ident(i) => Ok(Value::Bool(self.delete_ident(scope, &i.sym)?)),
                // `delete super.x` / `delete super[expr]`: the key expression runs (no ToPropertyKey), then it is a ReferenceError
                a::Expr::SuperProp(sp) => {
                    // GetThisBinding comes first: an uninitialised `this` (before `super()`) is its own ReferenceError
                    if matches!(self.this_of(scope), Value::Hole) {
                        return self.throw_error(
                            "ReferenceError",
                            "Must call super constructor in derived class before accessing 'this' or returning from derived constructor",
                        );
                    }
                    if let a::SuperProp::Computed(c) = &sp.prop {
                        self.eval(&c.expr, scope)?;
                    }
                    self.throw_error("ReferenceError", "Unsupported reference to 'super'")
                }
                // any other operand is evaluated for its effects, then `delete` is true
                other => {
                    self.eval(other, scope)?;
                    Ok(Value::Bool(true))
                }
            },
            _ => {
                let v = self.eval(&u.arg, scope)?;
                // `-`, `+` and `~` convert an object operand through ToPrimitive first (`-Object(1n)` is a BigInt negation)
                let v = match (&v, u.op) {
                    (
                        Value::Object(_),
                        a::UnaryOp::Minus | a::UnaryOp::Plus | a::UnaryOp::Tilde,
                    ) if !is_symbol_object(&v) => self.primitive_of(&v, extras::Hint::Number)?,
                    _ => v,
                };
                Ok(match u.op {
                    a::UnaryOp::Bang => Value::Bool(!v.truthy()),
                    a::UnaryOp::Minus => match &v {
                        Value::BigInt(b) => bigint::big(-(**b).clone()),
                        _ => Value::Number(-self.tonum_numeric(&v)?),
                    },
                    a::UnaryOp::Plus if matches!(v, Value::BigInt(_)) => {
                        return self
                            .throw_error("TypeError", "Cannot convert a BigInt value to a number")
                    }
                    a::UnaryOp::Plus => Value::Number(self.tonum(&v)?),
                    a::UnaryOp::Tilde => match &v {
                        Value::BigInt(b) => bigint::big(-(**b).clone() - 1),
                        _ => Value::Number(!to_int32(self.tonum_numeric(&v)?) as f64),
                    },
                    a::UnaryOp::Void => Value::Undefined,
                    _ => return unsupported("unary operator"),
                })
            }
        }
    }

    /// The value of a right-hand side that is a number literal or a variable holding a number.
    /// Reading it has no side effects, so it may be read before the left operand.
    fn pure_number(&self, scope: &Rc<Scope>, e: &a::Expr) -> Option<f64> {
        match e {
            a::Expr::Lit(a::Lit::Num(n)) => Some(n.value),
            a::Expr::Ident(i) => match self.lookup_ident(scope, i)? {
                Value::Number(n) => Some(n),
                _ => None,
            },
            _ => None,
        }
    }

    /// `x op= n` and `x = x op n` on a mutable number binding with a pure numeric `n`: one scope
    /// walk, no `binary()`. `None` leaves everything untouched for the generic path.
    fn ident_rmw_fast(&self, scope: &Rc<Scope>, name: &str, asg: &a::AssignExpr) -> Option<Value> {
        // a global write is published (`assign_var`), so the in-place path leaves it to the generic one
        if self.global_write_publishes(name) {
            return None;
        }
        use a::AssignOp as A;
        use a::BinaryOp as B;
        let (op, rhs) = match asg.op {
            A::AddAssign => (B::Add, &*asg.right),
            A::SubAssign => (B::Sub, &*asg.right),
            A::MulAssign => (B::Mul, &*asg.right),
            A::DivAssign => (B::Div, &*asg.right),
            A::ModAssign => (B::Mod, &*asg.right),
            A::Assign => match &*asg.right {
                a::Expr::Bin(b)
                    if matches!(b.op, B::Add | B::Sub | B::Mul | B::Div | B::Mod)
                        && matches!(&*b.left, a::Expr::Ident(i) if &*i.sym == name) =>
                {
                    (b.op, &*b.right)
                }
                _ => return None,
            },
            _ => return None,
        };
        let r = self.pure_number(scope, rhs)?;
        with_binding_mut(scope, name, |b| {
            if !b.mutable {
                return None;
            }
            let Value::Number(l) = b.value else {
                return None;
            };
            let v = number_binop(op, l, r)?;
            b.value = v.clone();
            Some(v)
        })
    }

    fn eval_assign(&mut self, asg: &a::AssignExpr, scope: &Rc<Scope>) -> R<Value> {
        use a::AssignOp as A;
        let target = match &asg.left {
            a::AssignTarget::Simple(t) => t,
            a::AssignTarget::Pat(p) => {
                let value = self.eval(&asg.right, scope)?;
                let pat = match p {
                    a::AssignTargetPat::Array(ap) => a::Pat::Array(ap.clone()),
                    a::AssignTargetPat::Object(op) => a::Pat::Object(op.clone()),
                    a::AssignTargetPat::Invalid(_) => return unsupported("assignment target"),
                };
                self.bind_pattern(&pat, value.clone(), scope, false)?;
                return Ok(value);
            }
        };
        // `(x) = f` is not an IsIdentifierRef target: the function stays anonymous
        let mut named = true;
        let mut target_expr: Option<&a::Expr> = None;
        let t = target;
        if let a::SimpleAssignTarget::Paren(p) = t {
            named = false;
            let mut e = &*p.expr;
            while let a::Expr::Paren(q) = e {
                e = &q.expr;
            }
            target_expr = Some(e);
        }
        if named {
            if let a::SimpleAssignTarget::Ident(i) = target {
                if let Some(v) = self.ident_rmw_fast(scope, &i.id.sym, asg) {
                    return Ok(v);
                }
            }
        }
        // the target's object and key are evaluated once, before the right-hand side; a computed key's
        // ToPropertyKey runs at GetValue (compound) or PutValue (plain), once
        let plain = matches!(asg.op, A::Assign);
        let mut loc = match (target_expr, target) {
            (Some(e), _) => self.loc_of_deferred(e, Some(asg), scope)?,
            (None, a::SimpleAssignTarget::Ident(i)) => self.ident_loc(&i.id, Some(asg), scope)?,
            (None, a::SimpleAssignTarget::Member(m)) => {
                let obj = self.eval(&m.obj, scope)?;
                self.member_loc_raw(obj, &m.prop, scope)?
            }
            (None, a::SimpleAssignTarget::SuperProp(sp)) => self.super_loc(sp, scope)?,
            _ => return unsupported("assignment target"),
        };
        if !plain {
            loc = self.settle_loc(loc)?;
        }
        let named = named && matches!(&loc, Loc::Ident(_) | Loc::Ref(..));
        let value = match asg.op {
            A::Assign => {
                if let (true, Loc::Ident(id) | Loc::Ref(id, _)) = (named, &loc) {
                    hint_class_name(self, &asg.right, &id.sym);
                }
                let v = self.eval(&asg.right, scope)?;
                if let (true, Loc::Ident(id) | Loc::Ref(id, _)) = (named, &loc) {
                    name_if_anonymous_def(&asg.right, &v, &id.sym);
                }
                v
            }
            A::AndAssign | A::OrAssign | A::NullishAssign => {
                let cur = self.read_loc(&loc, scope)?;
                let keep = match asg.op {
                    A::AndAssign => !cur.truthy(),
                    A::OrAssign => cur.truthy(),
                    _ => !matches!(cur, Value::Undefined | Value::Null),
                };
                if keep {
                    return Ok(cur);
                }
                let v = self.eval(&asg.right, scope)?;
                if let (true, Loc::Ident(id) | Loc::Ref(id, _)) = (named, &loc) {
                    name_if_anonymous_def(&asg.right, &v, &id.sym);
                }
                v
            }
            op => {
                let mut cur = self.read_loc(&loc, scope)?;
                let rhs = self.eval(&asg.right, scope)?;
                // `s += x` with a primitive `x` (no user code can run in ToPrimitive)
                let append = matches!(op, A::AddAssign)
                    && matches!(cur, Value::Str(_))
                    && matches!(
                        rhs,
                        Value::Str(_)
                            | Value::Number(_)
                            | Value::Bool(_)
                            | Value::Null
                            | Value::Undefined
                            | Value::BigInt(_)
                    );
                let append = append
                    && !matches!(&loc, Loc::Ident(id) if self.global_write_publishes(&id.sym));
                if let (true, Loc::Ident(id)) = (append, &loc) {
                    let rs = self.to_str(&rhs);
                    if let Some(v) = append_in_place(scope, &id.sym, &mut cur, &rs) {
                        return Ok(v);
                    }
                }
                // both Numbers: no coercion, no user code (same operators as `number_binop`)
                if let (Value::Number(x), Value::Number(y)) = (&cur, &rhs) {
                    if let Some(v) = compound_binop(op).and_then(|b| number_binop(b, *x, *y)) {
                        self.write_loc(&loc, v.clone(), scope)?;
                        return Ok(v);
                    }
                }
                let Some(bop) = compound_binop(op) else {
                    return unsupported("assignment operator");
                };
                self.binary(bop, &cur, &rhs)?
            }
        };
        self.write_loc(&loc, value.clone(), scope)?;
        Ok(value)
    }

    fn eval_ident(&mut self, i: &a::Ident, scope: &Rc<Scope>) -> R<Value> {
        if scope.in_with {
            return match self.with_ref_get(scope, &i.sym)? {
                Some((v, _)) => Ok(v),
                None => self.throw_error("ReferenceError", &format!("{} is not defined", &*i.sym)),
            };
        }
        match self.lookup_ident(scope, i) {
            Some(Value::Hole) => self.throw_error(
                "ReferenceError",
                &format!("Cannot access '{}' before initialization", &*i.sym),
            ),
            Some(v) => Ok(v),
            // a property of the global object itself (an accessor from `Object.defineProperty(globalThis, ..)`)
            None => {
                // a lexical global of an earlier "use strict" script
                if let Some(sc) = self.strict_script_slot(&i.sym) {
                    let v = sc.vars.borrow().get(&i.sym).map(|b| b.value.clone());
                    return match v {
                        Some(Value::Hole) => self.throw_error(
                            "ReferenceError",
                            &format!("Cannot access '{}' before initialization", &*i.sym),
                        ),
                        Some(v) => Ok(v),
                        None => Ok(Value::Undefined),
                    };
                }
                if let Some(slot) = self.global_own_slot(&i.sym) {
                    return match slot {
                        Slot::Data(v) => Ok(v),
                        Slot::Accessor { get: Some(g), .. } => {
                            let this = Value::Object(self.global_object.clone());
                            self.call(&g, &this, &[])
                        }
                        _ => Ok(Value::Undefined),
                    };
                }
                // the global object inherits from Object.prototype (`toString`, `hasOwnProperty`, ...)
                match find_in_chain(&self.object_proto, &i.sym) {
                    Some(Slot::Data(v)) => Ok(v),
                    _ => self.throw_error("ReferenceError", &format!("{} is not defined", &*i.sym)),
                }
            }
        }
    }

    /// The scope of an earlier "use strict" script that declared the lexical global `name` (a let/const/class there
    /// is part of the global lexical environment, but its script runs in a strict child scope).
    fn strict_script_slot(&self, name: &str) -> Option<Rc<Scope>> {
        self.strict_script_scopes
            .iter()
            .find(|s| s.vars.borrow().contains_key(name))
            .cloned()
    }

    /// The slot of a property that lives on the global object itself rather than in a scope binding.
    fn global_own_slot(&self, name: &str) -> Option<Slot> {
        self.global_object
            .raw_props
            .borrow()
            .iter()
            .find(|p| &*p.key == name)
            .map(|p| p.slot.clone())
    }

    /// The (object, key) of a member access, with a non-negative integer key kept numeric so that
    /// `arr[i]` never builds the key string.
    fn member_loc<'a>(
        &mut self,
        obj: Value,
        prop: &'a a::MemberProp,
        scope: &Rc<Scope>,
    ) -> R<Loc<'a>> {
        let loc = self.member_loc_raw(obj, prop, scope)?;
        self.settle_loc(loc)
    }

    /// `member_loc` that leaves an object key unconverted (`Loc::Raw`): ToPropertyKey is the caller's to run.
    fn member_loc_raw<'a>(
        &mut self,
        obj: Value,
        prop: &'a a::MemberProp,
        scope: &Rc<Scope>,
    ) -> R<Loc<'a>> {
        if let a::MemberProp::Computed(c) = prop {
            let kv = self.eval(&c.expr, scope)?;
            if let Value::Number(n) = &kv {
                // Range first (rejects NaN), then an exact-integer round trip: no libm `fract` call.
                if *n >= 0.0 && *n < 4294967295.0 && (*n as u32) as f64 == *n {
                    return Ok(Loc::Index(obj, *n as usize));
                }
            }
            if matches!(kv, Value::Object(_)) {
                return Ok(Loc::Raw(obj, kv));
            }
            return Ok(Loc::Prop(obj, Key::Owned(self.key_of(&kv))));
        }
        Ok(Loc::Prop(obj, self.member_key(prop, scope)?))
    }

    /// Runs the pending ToPropertyKey of a `Raw` location (once: the result replaces it).
    fn settle_loc<'a>(&mut self, loc: Loc<'a>) -> R<Loc<'a>> {
        match loc {
            Loc::Raw(obj, k) => {
                let key = self.raw_key(&obj, &k)?;
                Ok(Loc::Prop(obj, Key::Owned(key)))
            }
            Loc::RawSuper(base, this, k) => {
                let key = self.prop_key(&k)?;
                Ok(Loc::Super(base, this, key))
            }
            l => Ok(l),
        }
    }

    /// CopyDataProperties: the own enumerable properties of `src` (a proxy through its `ownKeys` and
    /// `getOwnPropertyDescriptor` traps, in trap order), except `excluded`, defined on `dst`.
    pub(crate) fn copy_data_properties(
        &mut self,
        dst: &Obj,
        src: &Value,
        excluded: &[Rc<str>],
    ) -> R<()> {
        if let Value::Object(o) = src {
            if matches!(&*o.kind.borrow(), Kind::Proxy(_)) {
                let keys = self.proxy_own_keys(o, false)?.unwrap_or_default();
                for kv in keys {
                    let k = self.key_of(&kv);
                    if excluded.contains(&k) {
                        continue;
                    }
                    let d = self.proxy_gopd(o, &k)?;
                    if matches!(d, Value::Object(_)) && self.get(&d, "enumerable")?.truthy() {
                        let v = self.get(src, &k)?;
                        put(dst, &k, v);
                    }
                }
                return Ok(());
            }
        }
        let keys: Vec<Rc<str>> = self
            .own_keys(src)
            .into_iter()
            .chain(self.own_enumerable_symbol_keys(src))
            .collect();
        for k in keys {
            if !excluded.contains(&k) {
                let v = self.get(src, &k)?;
                put(dst, &k, v);
            }
        }
        Ok(())
    }

    /// ToPropertyKey of a deferred key, after the base passed RequireObjectCoercible.
    pub(crate) fn raw_key(&mut self, obj: &Value, k: &Value) -> R<Rc<str>> {
        if matches!(obj, Value::Undefined | Value::Null) {
            let what = if matches!(obj, Value::Null) {
                "null"
            } else {
                "undefined"
            };
            return self.throw_error("TypeError", &format!("Cannot read properties of {what}"));
        }
        self.prop_key(k)
    }

    /// `super.x` / `super[e]`: the `this` binding, then the key expression, then the home object's
    /// prototype (GetSuperBase), all before the key is converted.
    fn super_loc<'a>(&mut self, sp: &'a a::SuperPropExpr, scope: &Rc<Scope>) -> R<Loc<'a>> {
        let this = self.this_checked(scope)?;
        match &sp.prop {
            a::SuperProp::Ident(i) => {
                let base = self.super_base(scope)?;
                Ok(Loc::Super(base, this, i.sym.as_ref().into()))
            }
            a::SuperProp::Computed(c) => {
                let kv = self.eval(&c.expr, scope)?;
                let base = self.super_base(scope)?;
                if matches!(kv, Value::Object(_)) {
                    return Ok(Loc::RawSuper(base, this, kv));
                }
                Ok(Loc::Super(base, this, self.key_of(&kv)))
            }
        }
    }

    /// An identifier target. Its reference is resolved before the right-hand side only where that can be
    /// observed: inside a `with`, or when the right-hand side holds a direct `eval` (which may declare a
    /// nearer binding).
    fn ident_loc<'a>(
        &mut self,
        id: &'a a::Ident,
        asg: Option<&a::AssignExpr>,
        scope: &Rc<Scope>,
    ) -> R<Loc<'a>> {
        if scope.in_with || asg.is_some_and(|a| self.rhs_has_direct_eval(a)) {
            let r = self.resolve_ref(scope, &id.sym)?;
            return Ok(Loc::Ref(id, r));
        }
        // strict code: a reference that is unresolvable now stays so, even if the right-hand side creates the
        // global; PutValue then throws
        if scope.strict.get()
            && asg.is_some_and(|a| {
                matches!(a.op, a::AssignOp::Assign)
                    && !matches!(
                        &*a.right,
                        a::Expr::Lit(_) | a::Expr::Ident(_) | a::Expr::Fn(_) | a::Expr::Arrow(_)
                    )
            })
            && self.ident_unresolvable(scope, &id.sym)
        {
            return Ok(Loc::Ref(id, IdRef::Unresolvable));
        }
        Ok(Loc::Ident(id))
    }

    /// Whether `name` resolves to no binding, `with` object, script lexical or global object property.
    fn ident_unresolvable(&self, scope: &Rc<Scope>, name: &str) -> bool {
        let bit = name_bit(name);
        let mut cur = Some(&**scope);
        while let Some(s) = cur {
            if s.mask.get() & bit != 0 && (s.with.is_some() || s.vars.borrow().contains_key(name)) {
                return false;
            }
            cur = s.parent.as_deref();
        }
        self.strict_script_slot(name).is_none() && self.global_own_slot(name).is_none()
    }

    fn rhs_has_direct_eval(&mut self, asg: &a::AssignExpr) -> bool {
        #[derive(Default)]
        struct Finder(bool);
        impl Visit for Finder {
            fn visit_call_expr(&mut self, n: &a::CallExpr) {
                if let a::Callee::Expr(callee) = &n.callee {
                    self.0 |= is_direct_eval(callee);
                }
                n.visit_children_with(self);
            }
        }
        let key = (self.run_id, asg.span.lo.0);
        if let Some(c) = self.eval_rhs.get(&key) {
            return *c;
        }
        let mut f = Finder::default();
        asg.right.visit_with(&mut f);
        self.eval_rhs.insert(key, f.0);
        f.0
    }

    /// ResolveBinding: where `name` is bound on the chain, a `with` object tested with `HasBinding`.
    fn resolve_ref(&mut self, scope: &Rc<Scope>, name: &str) -> R<IdRef> {
        let bit = name_bit(name);
        let mut cur = scope.clone();
        loop {
            if cur.mask.get() & bit != 0 {
                if let Some(o) = &cur.with {
                    if self.with_has(o, name)? {
                        return Ok(IdRef::Obj(o.clone()));
                    }
                } else if cur.vars.borrow().contains_key(name) {
                    return Ok(IdRef::Decl(cur));
                }
            }
            match cur.parent.clone() {
                Some(p) => cur = p,
                None => return Ok(IdRef::Unresolved),
            }
        }
    }

    /// GetValue of a resolved identifier reference.
    fn get_ref(&mut self, r: &IdRef, id: &a::Ident, scope: &Rc<Scope>) -> R<Value> {
        match r {
            IdRef::Obj(o) => {
                let ov = Value::Object(o.clone());
                if !self.has_property(&ov, &id.sym)? {
                    if scope.strict.get() {
                        return self.throw_error(
                            "ReferenceError",
                            &format!("{} is not defined", &*id.sym),
                        );
                    }
                    return Ok(Value::Undefined);
                }
                self.get(&ov, &id.sym)
            }
            IdRef::Decl(s) => {
                let v = s.vars.borrow().get(&id.sym).map(|b| b.value.clone());
                match v {
                    Some(Value::Hole) => self.throw_error(
                        "ReferenceError",
                        &format!("Cannot access '{}' before initialization", &*id.sym),
                    ),
                    Some(v) => Ok(v),
                    None => self.eval_ident(id, scope),
                }
            }
            IdRef::Unresolved | IdRef::Unresolvable => self.eval_ident(id, scope),
        }
    }

    /// PutValue of a resolved identifier reference.
    fn put_ref(&mut self, r: &IdRef, id: &a::Ident, value: Value, scope: &Rc<Scope>) -> R<()> {
        let strict = scope.strict.get();
        match r {
            IdRef::Obj(o) => {
                let ov = Value::Object(o.clone());
                // SetMutableBinding always asks HasProperty (observable through a Proxy); only a strict write
                // to a vanished binding fails
                if !self.has_property(&ov, &id.sym)? && strict {
                    return self
                        .throw_error("ReferenceError", &format!("{} is not defined", &*id.sym));
                }
                self.set_impl(&ov, &id.sym, value, strict)
            }
            IdRef::Decl(s) if !std::ptr::eq(&**s, &*self.global) => {
                let outcome = s.vars.borrow_mut().get_mut(&id.sym).map(|b| {
                    if b.mutable && !matches!(b.value, Value::Hole) {
                        b.value = value.clone();
                        Some(true)
                    } else if b.mutable {
                        None
                    } else {
                        Some(false)
                    }
                });
                match outcome {
                    Some(Some(true)) => Ok(()),
                    Some(Some(false)) => {
                        self.throw_error("TypeError", "Assignment to constant variable.")
                    }
                    Some(None) => self.throw_error(
                        "ReferenceError",
                        &format!("Cannot access '{}' before initialization", &*id.sym),
                    ),
                    None => self.assign_var(scope, &id.sym, value, strict),
                }
            }
            IdRef::Unresolvable => {
                self.strict_fail(strict, "ReferenceError", |_| {
                    format!("{} is not defined", &*id.sym)
                })?;
                self.assign_var(scope, &id.sym, value, strict)
            }
            _ => self.assign_var(scope, &id.sym, value, strict),
        }
    }

    /// The location of a parenthesised assignment target (`(a.b) = 1`, `(x) = 1`, `(super.x) = 1`), the key
    /// left unconverted.
    fn loc_of_deferred<'a>(
        &mut self,
        target: &'a a::Expr,
        asg: Option<&a::AssignExpr>,
        scope: &Rc<Scope>,
    ) -> R<Loc<'a>> {
        match target {
            a::Expr::Ident(i) => self.ident_loc(i, asg, scope),
            a::Expr::Member(m) => {
                let obj = self.eval(&m.obj, scope)?;
                self.member_loc_raw(obj, &m.prop, scope)
            }
            a::Expr::SuperProp(sp) => self.super_loc(sp, scope),
            a::Expr::Call(_) => {
                self.eval(target, scope)?;
                self.throw_error("ReferenceError", "Invalid left-hand side in assignment")
            }
            _ => unsupported("assignment target"),
        }
    }

    fn loc_of<'a>(&mut self, target: &'a a::Expr, scope: &Rc<Scope>) -> R<Loc<'a>> {
        match target {
            a::Expr::Ident(i) => Ok(Loc::Ident(i)),
            a::Expr::Member(m) => {
                let obj = self.eval(&m.obj, scope)?;
                self.member_loc(obj, &m.prop, scope)
            }
            a::Expr::SuperProp(sp) => {
                let loc = self.super_loc(sp, scope)?;
                self.settle_loc(loc)
            }
            a::Expr::Paren(p) => self.loc_of(&p.expr, scope),
            // Annex B: a call as an assignment target runs the call, then fails (the right side never runs)
            a::Expr::Call(_) => {
                self.eval(target, scope)?;
                self.throw_error("ReferenceError", "Invalid left-hand side in assignment")
            }
            _ => unsupported("assignment target"),
        }
    }

    fn read_loc(&mut self, loc: &Loc<'_>, scope: &Rc<Scope>) -> R<Value> {
        match loc {
            Loc::Ident(i) => self.eval_ident(i, scope),
            Loc::Ref(i, r) => self.get_ref(r, i, scope),
            Loc::Prop(obj, key) => self.get(obj, key),
            Loc::Index(obj, i) => self.get_index(obj, *i),
            Loc::Raw(obj, k) => {
                let key = self.raw_key(obj, k)?;
                self.get(obj, &key)
            }
            Loc::Super(base, this, key) => self.super_get(base, key, this),
            Loc::RawSuper(base, this, k) => {
                let key = self.prop_key(k)?;
                self.super_get(base, &key, this)
            }
        }
    }

    fn write_loc(&mut self, loc: &Loc<'_>, value: Value, scope: &Rc<Scope>) -> R<()> {
        let strict = scope.strict.get();
        match loc {
            Loc::Ident(i) => self.assign_var(scope, &i.sym, value, strict),
            Loc::Ref(i, r) => self.put_ref(r, i, value, scope),
            Loc::Prop(obj, key) => self.set_impl(obj, key, value, strict),
            Loc::Index(obj, i) => self.set_index(obj, *i, value, strict),
            Loc::Raw(obj, k) => {
                let key = self.raw_key(obj, k)?;
                self.set_impl(obj, &key, value, strict)
            }
            Loc::Super(base, this, key) => self.super_put(base, key, value, this, strict),
            Loc::RawSuper(base, this, k) => {
                let key = self.prop_key(k)?;
                self.super_put(base, &key, value, this, strict)
            }
        }
    }

    /// `super[key]` read: the base's `[[Get]]` with `this` as the receiver.
    fn super_get(&mut self, base: &Value, key: &str, this: &Value) -> R<Value> {
        match base {
            Value::Object(o) => crate::reflect::get(self, o, key, this),
            _ => self.throw_error(
                "TypeError",
                &format!("Cannot read properties of null (reading '{key}')"),
            ),
        }
    }

    /// `super[key] = v`: the base's `[[Set]]` with `this` as the receiver; a refusal throws when strict.
    fn super_put(
        &mut self,
        base: &Value,
        key: &str,
        v: Value,
        this: &Value,
        strict: bool,
    ) -> R<()> {
        let Value::Object(o) = base else {
            return self.throw_error(
                "TypeError",
                &format!("Cannot set properties of null (setting '{key}')"),
            );
        };
        let intr = crate::reflect::intrinsics(self);
        let ok = crate::reflect::set(self, o, key, v, this, &intr)?;
        if !ok && strict {
            return self.throw_error(
                "TypeError",
                &format!("Cannot assign to read only property '{key}' of object"),
            );
        }
        Ok(())
    }

    /// `obj[i]` for an integer `i`: arrays and typed arrays are indexed directly.
    fn get_index(&mut self, obj: &Value, i: usize) -> R<Value> {
        if let Value::Object(o) = obj {
            match &*o.kind.borrow() {
                Kind::Array(items) => {
                    if let Some(v) = array_elem(o, items, i) {
                        return Ok(v);
                    }
                }
                Kind::Typed(t) => return Ok(t.get_value(i).unwrap_or(Value::Undefined)),
                _ => {}
            }
        }
        // an exotic array's hole may be an accessor in its side table: the generic [[Get]] decides
        self.get(obj, &i.to_string())
    }

    /// `obj[i] = value` for an integer index; `strict` as for `set_impl`.
    pub(crate) fn set_index(&mut self, obj: &Value, i: usize, value: Value, strict: bool) -> R<()> {
        if let Value::Object(o) = obj {
            if !o.frozen.get() && o.ext.get() == 0 && !o.len_ro.get() {
                // an absent element of an array under a Proxy prototype is written through its `set` trap
                let proxy_proto = o
                    .proto
                    .borrow()
                    .as_ref()
                    .is_some_and(|p| matches!(&*p.kind.borrow(), Kind::Proxy(_)));
                // `Array.prototype` holding an index accessor makes every absent element a write the setter sees
                let proto_idx = array_has_elems(&self.array_proto) || self.object_proto_has_index();
                if let Kind::Array(items) = &mut *o.kind.borrow_mut() {
                    // a hole may be a side-table element (an accessor): the generic path decides
                    if i < items.len()
                        && (!o.is_exotic() || !matches!(items[i], Value::Hole))
                        && (!proxy_proto || !matches!(items[i], Value::Hole))
                        && (!proto_idx || !matches!(items[i], Value::Hole))
                    {
                        items[i] = value;
                        return Ok(());
                    }
                    // an exotic array takes its appends through `set_impl` (its tail may hold sparse entries)
                    if i == items.len() && !o.is_exotic() && !proxy_proto && !proto_idx {
                        let cap = items.capacity();
                        items.push(value);
                        grow_slots(o, std::mem::size_of::<Value>(), cap, items.capacity());
                        return Ok(());
                    }
                }
            }
        }
        self.set_impl(obj, &i.to_string(), value, strict)
    }

    fn store(&mut self, target: &a::Expr, value: Value, scope: &Rc<Scope>) -> R<()> {
        let loc = self.loc_of(target, scope)?;
        self.write_loc(&loc, value, scope)
    }

    /// ToNumeric(v) for an operand: ToPrimitive (a Symbol is a TypeError), then a Number or BigInt.
    fn numeric_operand(&mut self, v: &Value) -> R<Value> {
        let p = if matches!(v, Value::Object(_)) && !is_symbol_object(v) {
            self.primitive_of(v, extras::Hint::Number)?
        } else {
            v.clone()
        };
        if is_symbol_object(&p) {
            return self.throw_error("TypeError", "Cannot convert a Symbol value to a number");
        }
        Ok(match p {
            Value::BigInt(_) => p,
            other => Value::Number(self.tonum_numeric(&other)?),
        })
    }

    fn binary(&mut self, op: a::BinaryOp, l: &Value, r: &Value) -> R<Value> {
        use a::BinaryOp as B;
        // numeric operators convert the left operand completely (ToPrimitive, Symbol check) before the right one
        if matches!(
            op,
            B::Sub
                | B::Mul
                | B::Div
                | B::Mod
                | B::Exp
                | B::BitAnd
                | B::BitOr
                | B::BitXor
                | B::LShift
                | B::RShift
                | B::ZeroFillRShift
        ) && (matches!(l, Value::Object(_)) || matches!(r, Value::Object(_)))
        {
            let ln = self.numeric_operand(l)?;
            let rn = self.numeric_operand(r)?;
            return self.binary(op, &ln, &rn);
        }
        // `+` converts a Symbol operand before ToPrimitive could turn it into its `toString` text
        if matches!(op, B::Add) {
            self.reject_symbol_operand(l)?;
            self.reject_symbol_operand(r)?;
        } else if !matches!(
            op,
            B::EqEq | B::NotEq | B::EqEqEq | B::NotEqEq | B::In | B::InstanceOf
        ) && (is_symbol_object(l) || is_symbol_object(r))
        {
            // ToPrimitive would turn the Symbol into its `toString` text, which then reads as NaN
            return self.throw_error("TypeError", "Cannot convert a Symbol value to a number");
        }
        // objects take part in arithmetic / comparison through ToPrimitive
        let (lp0, rp0);
        let (l, r) = if matches!(l, Value::Object(_)) || matches!(r, Value::Object(_)) {
            let hint = if matches!(op, B::Add) {
                extras::Hint::Default
            } else {
                extras::Hint::Number
            };
            if matches!(
                op,
                B::Add
                    | B::Sub
                    | B::Mul
                    | B::Div
                    | B::Mod
                    | B::Exp
                    | B::Lt
                    | B::LtEq
                    | B::Gt
                    | B::GtEq
                    | B::BitAnd
                    | B::BitOr
                    | B::BitXor
                    | B::LShift
                    | B::RShift
                    | B::ZeroFillRShift
            ) {
                lp0 = self.primitive_of(l, hint)?;
                rp0 = self.primitive_of(r, hint)?;
                // ToPrimitive may itself return a Symbol (`y[Symbol.toPrimitive] = () => Symbol()`): ToNumber / ToString throw
                if matches!(op, B::Add) && (is_symbol_object(&lp0) || is_symbol_object(&rp0)) {
                    return self
                        .throw_error("TypeError", "Cannot convert a Symbol value to a primitive");
                }
                (&lp0, &rp0)
            } else {
                (l, r)
            }
        } else {
            (l, r)
        };
        if matches!(l, Value::BigInt(_)) || matches!(r, Value::BigInt(_)) {
            if let Some(v) = self.big_binary(op, l, r)? {
                return Ok(v);
            }
        }
        let num =
            |it: &mut Interp| -> R<(f64, f64)> { Ok((it.tonum_numeric(l)?, it.tonum_numeric(r)?)) };
        Ok(match op {
            B::Add => {
                let (lp, rp) = (l.clone(), r.clone());
                if matches!(lp, Value::Str(_)) || matches!(rp, Value::Str(_)) {
                    let (ls, rs) = (self.to_str(&lp), self.to_str(&rp));
                    Value::Str(JsStr::concat(&ls, &rs))
                } else {
                    Value::Number(self.tonum_numeric(&lp)? + self.tonum_numeric(&rp)?)
                }
            }
            B::Sub => {
                let (x, y) = num(self)?;
                Value::Number(x - y)
            }
            B::Mul => {
                let (x, y) = num(self)?;
                Value::Number(x * y)
            }
            B::Div => {
                let (x, y) = num(self)?;
                Value::Number(x / y)
            }
            B::Mod => {
                let (x, y) = num(self)?;
                Value::Number(js_rem(x, y))
            }
            B::Exp => {
                let (x, y) = num(self)?;
                // `powf` differs from Number::exponentiate when |x| is 1 and y is infinite (NaN in JS)
                Value::Number(if x.abs() == 1.0 && y.is_infinite() {
                    f64::NAN
                } else {
                    x.powf(y)
                })
            }
            B::BitAnd => {
                let (x, y) = num(self)?;
                Value::Number((to_int32(x) & to_int32(y)) as f64)
            }
            B::BitOr => {
                let (x, y) = num(self)?;
                Value::Number((to_int32(x) | to_int32(y)) as f64)
            }
            B::BitXor => {
                let (x, y) = num(self)?;
                Value::Number((to_int32(x) ^ to_int32(y)) as f64)
            }
            B::LShift => {
                let (x, y) = num(self)?;
                Value::Number(to_int32(x).wrapping_shl(to_int32(y) as u32 & 31) as f64)
            }
            B::RShift => {
                let (x, y) = num(self)?;
                Value::Number((to_int32(x) >> (to_int32(y) as u32 & 31)) as f64)
            }
            B::ZeroFillRShift => {
                let (x, y) = num(self)?;
                Value::Number(((to_int32(x) as u32) >> (to_int32(y) as u32 & 31)) as f64)
            }
            B::EqEqEq => Value::Bool(strict_equals(l, r)),
            B::NotEqEq => Value::Bool(!strict_equals(l, r)),
            B::EqEq => Value::Bool(self.loose_equals(l, r)?),
            B::NotEq => Value::Bool(!self.loose_equals(l, r)?),
            B::Lt | B::LtEq | B::Gt | B::GtEq => {
                if let (Value::Str(x), Value::Str(y)) = (l, r) {
                    let ord = builtins::cmp_utf16(x, y);
                    return Ok(Value::Bool(match op {
                        B::Lt => ord.is_lt(),
                        B::LtEq => ord.is_le(),
                        B::Gt => ord.is_gt(),
                        _ => ord.is_ge(),
                    }));
                }
                let (x, y) = num(self)?;
                Value::Bool(match op {
                    B::Lt => x < y,
                    B::LtEq => x <= y,
                    B::Gt => x > y,
                    _ => x >= y,
                })
            }
            B::InstanceOf => Value::Bool(self.instance_of(l, r)?),
            B::In => {
                let key = self.key_of(l);
                if !matches!(r, Value::Object(_)) {
                    let (key_text, subject) = (self.tostr(l)?, self.tostr(r)?);
                    return self.throw_error(
                        "TypeError",
                        &format!(
                            "Cannot use 'in' operator to search for '{key_text}' in {subject}"
                        ),
                    );
                }
                Value::Bool(self.has_property(r, &key)?)
            }
            _ => return unsupported("binary operator"),
        })
    }

    /// InstanceofOperator(l, r): a non-object `r` and a non-callable `r` without a usable `@@hasInstance` throw.
    pub(crate) fn instance_of(&mut self, l: &Value, r: &Value) -> R<bool> {
        if !matches!(r, Value::Object(_)) {
            return self.throw_error(
                "TypeError",
                "Right-hand side of 'instanceof' is not an object",
            );
        }
        let key = match self.rt.has_instance_key.clone() {
            Some(k) => k,
            None => {
                let k = self.well_known_key("hasInstance");
                self.rt.has_instance_key = Some(k.clone());
                k
            }
        };
        let handler = self.get(r, &key)?;
        if !matches!(handler, Value::Undefined | Value::Null) {
            if !handler.is_callable() {
                let shown = match &handler {
                    Value::Object(_) => "#<Object>".to_string(),
                    v => self.to_str(v).to_string(),
                };
                return self.throw_error("TypeError", &format!("{shown} is not a function"));
            }
            if !self.is_default_has_instance(&handler) {
                let res = self.call(&handler, r, std::slice::from_ref(l))?;
                return Ok(res.truthy());
            }
        }
        if !r.is_callable() {
            return self.throw_error(
                "TypeError",
                "Right-hand side of 'instanceof' is not callable",
            );
        }
        self.ordinary_has_instance(r, l)
    }

    /// OrdinaryHasInstance(c, o) for a callable `c`; a bound function defers to its target.
    pub(crate) fn ordinary_has_instance(&mut self, c: &Value, o: &Value) -> R<bool> {
        if let Value::Object(co) = c {
            if let Some(t) = self.rt.bound_target(co) {
                return self.instance_of(o, &t);
            }
        }
        let Value::Object(o) = o else {
            return Ok(false);
        };
        let proto = self.get(c, "prototype")?;
        let Value::Object(p) = &proto else {
            let shown = self.to_str(&proto);
            return self.throw_error(
                "TypeError",
                &format!("Function has non-object prototype '{shown}' in instanceof check"),
            );
        };
        let mut cur = self.proto_step(o)?;
        while let Some(c) = cur {
            if Rc::ptr_eq(&c, p) {
                return Ok(true);
            }
            cur = self.proto_step(&c)?;
        }
        Ok(false)
    }

    /// `o.[[GetPrototypeOf]]()`, running a proxy's trap.
    fn proto_step(&mut self, o: &Obj) -> R<Option<Obj>> {
        if matches!(&*o.kind.borrow(), Kind::Proxy(_)) {
            return Ok(match self.proxy_get_prototype_of(o)? {
                Some(Value::Object(p)) => Some(p),
                _ => None,
            });
        }
        Ok(o.proto.borrow().clone())
    }

    fn loose_equals(&mut self, l: &Value, r: &Value) -> R<bool> {
        match (l, r) {
            (Value::Undefined | Value::Null, Value::Undefined | Value::Null) => Ok(true),
            (Value::Undefined | Value::Null, _) | (_, Value::Undefined | Value::Null) => Ok(false),
            (Value::Object(_), Value::Object(_)) if is_symbol_object(l) == is_symbol_object(r) => {
                Ok(strict_equals(l, r))
            }
            (Value::Str(_), Value::Str(_)) => Ok(strict_equals(l, r)),
            (Value::BigInt(x), Value::BigInt(y)) => Ok(x == y),
            (Value::BigInt(x), Value::Str(s)) | (Value::Str(s), Value::BigInt(x)) => {
                Ok(bigint::parse_bigint(s).is_some_and(|y| **x == y))
            }
            (Value::BigInt(x), o) | (o, Value::BigInt(x)) if !matches!(o, Value::Object(_)) => {
                let n = self.num(o);
                Ok(bigint::cmp_big_num(x, n) == Some(std::cmp::Ordering::Equal))
            }
            // an object operand against a primitive: ToPrimitive(default) of the object (errors propagate)
            (Value::Object(_), _) | (_, Value::Object(_)) => {
                let (lp, rp) = if matches!(l, Value::Object(_)) && !is_symbol_object(l) {
                    (self.primitive_of(l, extras::Hint::Default)?, r.clone())
                } else if matches!(r, Value::Object(_)) && !is_symbol_object(r) {
                    (l.clone(), self.primitive_of(r, extras::Hint::Default)?)
                } else {
                    // a Symbol against a non-Symbol primitive (or the like): never equal
                    return Ok(false);
                };
                self.loose_equals(&lp, &rp)
            }
            _ => {
                let (x, y) = (self.num(l), self.num(r));
                Ok(x == y)
            }
        }
    }
}

impl Default for Interp {
    fn default() -> Self {
        Interp::new()
    }
}

/// Source-like text of a callee for error messages (`a.b.c`), as V8 prints it.
fn expr_text(e: &a::Expr) -> String {
    match e {
        a::Expr::Ident(i) => i.sym.to_string(),
        a::Expr::This(_) => "this".into(),
        a::Expr::Paren(p) => expr_text(&p.expr),
        a::Expr::Member(m) => match &m.prop {
            a::MemberProp::Ident(p) => format!("{}.{}", expr_text(&m.obj), &*p.sym),
            _ => format!("{}[...]", expr_text(&m.obj)),
        },
        _ => "(intermediate value)".into(),
    }
}

fn fn_pats(params: &[a::Param]) -> Vec<a::Pat> {
    params.iter().map(|p| p.pat.clone()).collect()
}

pub(crate) fn arg(args: &[Value], i: usize) -> Value {
    args.get(i).cloned().unwrap_or(Value::Undefined)
}

fn find_own(o: &Obj, key: &str) -> Option<(Slot, bool)> {
    o.force_key(key);
    // no compaction: a run of `delete`s keeps its tombstones while their keys are probed
    let i = o.position_raw(key)?;
    let props = o.raw_props.v.borrow();
    let p = &props[i];
    Some((p.slot.clone(), p.enumerable))
}

/// `name` or `length` of a closure that has no real `Prop` for it, derived from its definition.
fn closure_name_or_length(def: &FuncDef, key: &str) -> Value {
    if key == "name" {
        def.name
            .clone()
            .map_or(Value::str(""), |n| Value::Str(n.into()))
    } else {
        Value::Number(
            def.params
                .iter()
                .take_while(|p| !matches!(p, a::Pat::Assign(_) | a::Pat::Rest(_)))
                .count() as f64,
        )
    }
}

/// `arguments`/`caller` as V8 gives a sloppy plain function: an own read-only, non-configurable data prop.
/// True only while no real own prop shadows it.
// ponytail: `caller` always reads null. Node answers the calling sloppy function, and thaw has no
// function-object call stack (`call_frames` holds FuncDefs only, PR #684); add the callee `Obj` to the frame.
pub(crate) fn is_legacy_fn_key(o: &Obj, key: &str) -> bool {
    matches!(key, "arguments" | "caller")
        && find_own(o, key).is_none()
        && builtins::sloppy_ordinary_obj(o)
}

/// The synthesized own `name`/`length` of closure `o` (`None` for any other key or object).
/// Natives get theirs from the builtin table (`builtin_table.rs`), so only closures synthesize.
pub(crate) fn synth_fn_own(o: &Obj, key: &str) -> Option<Value> {
    if is_legacy_fn_key(o, key) {
        return Some(Value::Null);
    }
    match &*o.kind.borrow() {
        Kind::Closure { def, .. }
            if (key == "name" || key == "length")
                && find_own(o, key).is_none()
                && !o.synth_gone(key) =>
        {
            Some(closure_name_or_length(def, key))
        }
        _ => None,
    }
}

/// What a property read needs from the first holder that has the key. Data clones only the
/// value and an accessor clones only its getter.
enum Read {
    Data(Value),
    Getter(Value),
    NoGetter,
    /// The lookup reached a Proxy in the prototype chain: its `[[Get]]` answers.
    Proxy(Obj),
}

/// Outcome of a `get` special case decided under one kind borrow.
enum Fast {
    Hit(Value),
    Global,
    Proxy,
    /// A symbol: its properties come from the running realm's `Symbol.prototype` (ToObject of a primitive).
    Symbol,
    Chain,
}

fn read_own(o: &ObjData, key: &str) -> Option<Read> {
    o.force_key(key);
    let Some(i) = o.position(key) else {
        // an Array exotic keeps its length and elements outside `raw_props`: a prototype that is an
        // Array (`Array.prototype`) serves them to the objects that inherit from it
        return match &*o.kind.borrow() {
            Kind::Array(items) if key == "length" => {
                Some(Read::Data(Value::Number(array_length(o, items.len()))))
            }
            Kind::Array(items) => array_index(key).and_then(|i| {
                if let Some(v) = array_elem(o, items, i) {
                    return Some(Read::Data(v));
                }
                array_entry(o, items, i).map(|e| match e.slot {
                    Slot::Data(v) => Read::Data(v),
                    Slot::Accessor { get: Some(g), .. } => Read::Getter(*g),
                    _ => Read::NoGetter,
                })
            }),
            _ => None,
        };
    };
    let props = o.raw_props.borrow();
    Some(match &props[i].slot {
        Slot::Data(v) => Read::Data(v.clone()),
        Slot::Accessor { get: Some(g), .. } => Read::Getter((**g).clone()),
        Slot::Accessor { .. } => Read::NoGetter,
        Slot::LazyProto { .. } => unreachable!("`force_key` runs before the slot is read"),
    })
}

/// Read `key` along the prototype chain of `o`, cloning one hop's Rc only when it moves up.
fn read_in_chain(o: &ObjData, key: &str) -> Option<Read> {
    if let Some(r) = read_own(o, key) {
        return Some(r);
    }
    let mut cur: Obj = o.proto.borrow().clone()?;
    loop {
        if matches!(&*cur.kind.borrow(), Kind::Proxy(_)) {
            return Some(Read::Proxy(cur));
        }
        if let Some(r) = read_own(&cur, key) {
            return Some(r);
        }
        let next = cur.proto.borrow().clone()?;
        cur = next;
    }
}

fn find_in_chain(o: &Obj, key: &str) -> Option<Slot> {
    let mut cur = Some(o.clone());
    while let Some(c) = cur {
        if let Some((s, _)) = find_own(&c, key) {
            return Some(s);
        }
        // an array's side-table element (an accessor or attribute element, e.g. on Array.prototype) is an own property
        if let (Some(i), Kind::Array(items)) = (array_index(key), &*c.kind.borrow()) {
            if let Some(e) = array_entry(&c, items, i) {
                return Some(e.slot);
            }
        }
        cur = c.proto.borrow().clone();
    }
    None
}

/// Index of the first property an array-index key `key` must precede, so integer keys stay
/// first in ascending order (`None`: not an array index, append).
/// Sizes `o`'s (still empty) property vector to exactly `n` entries, so the first `n` pushes do not take the
/// growth default of 4.
pub(crate) fn reserve_props(o: &ObjData, n: usize) {
    if n > 0 {
        o.raw_props.borrow_mut().reserve_exact(n);
        account(o);
    }
}

pub(crate) fn push_prop(o: &ObjData, props: &mut Vec<Prop>, p: Prop) {
    // Insertion order is kept; the integer-keys-first rule is applied when keys are enumerated
    // (`order_keys`), so appending stays O(1) and the hash index stays valid.
    let key = p.key.clone();
    let cap = props.capacity();
    props.push(p);
    grow_slots(o, std::mem::size_of::<Prop>(), cap, props.capacity());
    if let Some(index) = o.raw_props.index.borrow_mut().as_mut() {
        index.map.insert(key, props.len() - 1);
    }
}

/// Canonical array-index property key (`"0"`, `"17"`; not `"01"`, `"+1"`, `"1.0"`, `" 1"`, `"-0"`),
/// below 2^32 - 1. Every index-keyed site uses this one function.
#[inline]
pub(crate) fn array_index(k: &str) -> Option<usize> {
    let b = k.as_bytes();
    if b.is_empty() || !b[0].is_ascii_digit() || (b[0] == b'0' && b.len() > 1) || b.len() > 10 {
        return None;
    }
    k.parse::<u32>()
        .ok()
        .filter(|n| *n != u32::MAX)
        .map(|n| n as usize)
}

/// CanonicalNumericIndexString (spec 7.1.21): `-0`, or a key whose ToString(ToNumber(k)) is k itself
/// (`"-1"`, `"1.5"`, `"NaN"`, `"Infinity"`). Typed arrays route these keys away from ordinary properties.
pub(crate) fn canonical_numeric_index(k: &str) -> Option<f64> {
    if k == "-0" {
        return Some(-0.0);
    }
    // cheap reject: every canonical numeric string starts with a digit, '-', 'I' or 'N'
    match k.as_bytes().first()? {
        b'0'..=b'9' | b'-' | b'I' | b'N' => {}
        _ => return None,
    }
    let n = string_to_number(k);
    (number_to_string(n) == k).then_some(n)
}

/// Enumeration order of own keys: array indices ascending, then the rest in insertion order.
/// The name of the class whose prototype `o` directly inherits from, if it is a named class other than
/// `Object` (`class A {}; new A()` -> "A"). Null-prototype and plain objects give None.
fn class_instance_name(it: &mut Interp, o: &Obj) -> Option<Rc<str>> {
    let proto = o.proto.borrow().clone()?;
    let Some((Slot::Data(c @ Value::Object(_)), _)) = find_own(&proto, "constructor") else {
        return None;
    };
    match it.get(&c, "name") {
        Ok(Value::Str(name)) if !name.is_empty() && &*name != "Object" => Some(name.into_rc()),
        _ => None,
    }
}

pub(crate) fn order_keys(keys: Vec<Rc<str>>) -> Vec<Rc<str>> {
    if !keys.iter().any(|k| array_index(k).is_some()) {
        return keys;
    }
    let (mut indices, rest): (Vec<_>, Vec<_>) =
        keys.into_iter().partition(|k| array_index(k).is_some());
    indices.sort_by_key(|k| array_index(k));
    indices.extend(rest);
    indices
}

/// Create or overwrite an enumerable, writable data property.
/// Whether the calling thread's own stack still has room at `sp` (same reserve as `configure_stack`).
/// Whether `src` nests brackets deeper than `MAX_NEST`. A byte scan: string, template and comment text is
/// skipped, and so is a regex literal (a `/` after an operator or an opening token), so brackets there are not
/// counted. ponytail: `return /re/` reads as division, and a template's `${}` code is skipped with the template.
pub(crate) fn too_nested(src: &str) -> bool {
    let b = src.as_bytes();
    let (mut depth, mut max, mut i) = (0usize, 0usize, 0usize);
    // the last byte that is not whitespace (0 at the start)
    let mut prev = 0u8;
    while i < b.len() {
        let c = b[i];
        match c {
            q @ (b'\'' | b'"' | b'`') => {
                i += 1;
                while i < b.len() && b[i] != q {
                    i += if b[i] == b'\\' { 2 } else { 1 };
                }
            }
            b'\\' => i += 1,
            b'/' if b.get(i + 1) == Some(&b'/') => {
                while i < b.len() && b[i] != b'\n' {
                    i += 1;
                }
            }
            b'/' if b.get(i + 1) == Some(&b'*') => {
                i += 2;
                while i + 1 < b.len() && !(b[i] == b'*' && b[i + 1] == b'/') {
                    i += 1;
                }
                i += 1;
            }
            b'/' if prev == 0 || b"(,=:[!&|?{};+-*%<>~^".contains(&prev) => {
                // a regex literal: up to its closing `/` outside a class
                i += 1;
                let mut class = false;
                while i < b.len() && b[i] != b'\n' {
                    match b[i] {
                        b'\\' => i += 1,
                        b'[' => class = true,
                        b']' => class = false,
                        b'/' if !class => break,
                        _ => {}
                    }
                    i += 1;
                }
            }
            b'(' | b'[' | b'{' => {
                depth += 1;
                max = max.max(depth);
            }
            b')' | b']' | b'}' => depth = depth.saturating_sub(1),
            _ => {}
        }
        if !c.is_ascii_whitespace() {
            prev = c;
        }
        i += 1;
    }
    max > MAX_NEST
}

/// Whether `sp` is well above the bottom of the stack this thread runs on. A costack reports its own
/// bounds (the host thread's are wrong while it runs); otherwise the thread's stack from pthread.
fn thread_stack_has_room(sp: usize) -> bool {
    if let Some((lo, hi)) = costack::current_bounds() {
        let size = hi - lo;
        return sp >= lo + (size / 8 + (4 << 20)).min(size / 2);
    }
    host_thread_stack_has_room(sp)
}

/// One `(name, address)` pair of the program's host-symbol table (see [`thaw_tjs_register_host_symbols`]).
#[repr(C)]
pub struct HostSymbol {
    name: *const std::ffi::c_char,
    address: *const std::ffi::c_void,
}

static HOST_SYMBOLS: std::sync::atomic::AtomicPtr<HostSymbol> =
    std::sync::atomic::AtomicPtr::new(std::ptr::null_mut());
static HOST_SYMBOL_COUNT: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);

/// Called once by a compiled program's entry point with a static table of the runtime symbols thaw-js
/// calls back into (entries whose address is null are absent from this build). `host_symbol` consults it
/// before `dlsym`, so a platform without an exported dynamic symbol table (Windows) still resolves them.
///
/// # Safety
/// `table` must point to `count` entries that live for the whole process.
#[no_mangle]
pub unsafe extern "C" fn thaw_tjs_register_host_symbols(table: *const HostSymbol, count: usize) {
    use std::sync::atomic::Ordering::Release;
    HOST_SYMBOL_COUNT.store(count, Release);
    HOST_SYMBOLS.store(table.cast_mut(), Release);
}

/// The address of the runtime symbol `name` (`thaw_*`), or null when this program does not contain it.
/// Looks in the registered table first, then falls back to `dlsym(RTLD_DEFAULT)`.
pub(crate) fn host_symbol(name: &std::ffi::CStr) -> *mut std::ffi::c_void {
    use std::sync::atomic::Ordering::Acquire;
    let table = HOST_SYMBOLS.load(Acquire);
    if !table.is_null() {
        let count = HOST_SYMBOL_COUNT.load(Acquire);
        // SAFETY: `thaw_tjs_register_host_symbols` guarantees `count` valid entries with NUL-terminated names.
        let entries = unsafe { std::slice::from_raw_parts(table, count) };
        for entry in entries {
            if !entry.address.is_null() && unsafe { std::ffi::CStr::from_ptr(entry.name) } == name {
                return entry.address.cast_mut();
            }
        }
    }
    // SAFETY: plain symbol lookup in the running executable.
    #[cfg(unix)]
    return unsafe { libc::dlsym(libc::RTLD_DEFAULT, name.as_ptr()) };
    // Windows has no RTLD_DEFAULT; only the registered table resolves symbols there.
    #[cfg(not(unix))]
    std::ptr::null_mut()
}

#[cfg(target_os = "linux")]
fn host_thread_stack_has_room(sp: usize) -> bool {
    // SAFETY: plain pthread queries on the current thread with a zeroed attribute object.
    unsafe {
        let mut attr: libc::pthread_attr_t = std::mem::zeroed();
        if libc::pthread_getattr_np(libc::pthread_self(), &mut attr) != 0 {
            return false;
        }
        let mut addr: *mut libc::c_void = std::ptr::null_mut();
        let mut size: libc::size_t = 0;
        let ok = libc::pthread_attr_getstack(&attr, &mut addr, &mut size) == 0;
        libc::pthread_attr_destroy(&mut attr);
        ok && size != 0 && sp >= addr as usize + (size / 8 + (4 << 20)).min(size / 2)
    }
}

#[cfg(target_os = "macos")]
fn host_thread_stack_has_room(sp: usize) -> bool {
    // SAFETY: plain pthread queries on the current thread; Apple reports the high address.
    unsafe {
        let me = libc::pthread_self();
        let high = libc::pthread_get_stackaddr_np(me) as usize;
        let size = libc::pthread_get_stacksize_np(me);
        size != 0 && high >= size && sp >= high - size + (size / 8 + (4 << 20)).min(size / 2)
    }
}

#[cfg(not(any(target_os = "linux", target_os = "macos")))]
fn host_thread_stack_has_room(_sp: usize) -> bool {
    false
}

thread_local! {
    /// Property names seen by `put` and by literal property names, shared between objects. Bounded (see `intern_key`).
    static KEY_TABLE: RefCell<std::collections::HashSet<Rc<str>, std::hash::BuildHasherDefault<FxHasher>>> =
        RefCell::new(Default::default());
}

/// Longest key and most keys `intern_key` keeps: the table is for the few names a program's objects repeat, never
/// for computed or data-derived keys, so it cannot grow without bound.
const INTERNED_KEY_MAX_LEN: usize = 48;
const INTERNED_KEY_MAX_COUNT: usize = 4096;

/// The shared `Rc<str>` for the property name `key`: every object that gets a property called `x` shares one
/// allocation of the name instead of owning a copy (a copy is ~32 bytes). A name that is long, or arrives once the
/// table is full, is a fresh `Rc`, exactly as before. Keys are immutable and compared by text, so sharing is not
/// observable (property order, symbol keys, `__proto__` and integer-like names are untouched: only the allocation
/// behind the name changes).
pub(crate) fn intern_key(key: &str) -> Rc<str> {
    if key.len() > INTERNED_KEY_MAX_LEN {
        return key.into();
    }
    KEY_TABLE.with(|table| {
        let mut table = table.borrow_mut();
        if let Some(shared) = table.get(key) {
            return shared.clone();
        }
        let shared: Rc<str> = key.into();
        if table.len() < INTERNED_KEY_MAX_COUNT {
            table.insert(shared.clone());
        }
        shared
    })
}

pub(crate) fn put(o: &Obj, key: &str, value: Value) {
    put_key(o, key, || intern_key(key), value);
}

/// `put` for a key that is already an `Rc<str>`: a new property shares it instead of copying the text.
pub(crate) fn put_rc(o: &Obj, key: &Rc<str>, value: Value) {
    put_key(o, key, || key.clone(), value);
}

fn put_key(o: &Obj, key: &str, new_key: impl FnOnce() -> Rc<str>, value: Value) {
    let pos = o.position(key);
    let mut props = o.raw_props.borrow_mut();
    match pos.map(|i| &mut props[i]) {
        Some(p) => p.slot = Slot::Data(value),
        None => push_prop(
            o,
            &mut props,
            Prop {
                key: new_key(),
                slot: Slot::Data(value),
                enumerable: true,
                writable: true,
                configurable: true,
            },
        ),
    }
}

/// ES NamedEvaluation: an anonymous function, arrow or class (possibly parenthesized)
/// takes the property key it is assigned to as its name.
fn is_anonymous_fn_def(e: &a::Expr) -> bool {
    match e {
        a::Expr::Paren(p) => is_anonymous_fn_def(&p.expr),
        a::Expr::Arrow(_) => true,
        a::Expr::Fn(f) => f.ident.is_none(),
        a::Expr::Class(c) => c.ident.is_none(),
        _ => false,
    }
}

/// Give an anonymous closure an own `name` (a function's `def.name` is shared by every
/// closure from the same source, so the name lives on the object). Named functions and
/// functions that already have an own `name` are left alone.
fn name_anonymous_fn(v: &Value, name: &str) {
    if let Value::Object(o) = v {
        let anonymous =
            matches!(&*o.kind.borrow(), Kind::Closure { def, .. } if def.name.is_none());
        if anonymous && find_own(o, "name").is_none() {
            put_with(o, "name", Value::str(name), false, false, true);
        }
    }
}

/// The try/finally the parser lowers a `using` / `await using` declaration to: its finalizer calls `__thaw_using_end`.
fn is_using_lowering(t: &a::TryStmt) -> bool {
    let Some(f) = &t.finalizer else { return false };
    let Some(a::Stmt::Expr(e)) = f.stmts.first() else {
        return false;
    };
    let mut x = &*e.expr;
    if let a::Expr::Await(w) = x {
        x = &*w.arg;
    }
    let a::Expr::Call(c) = x else { return false };
    matches!(&c.callee, a::Callee::Expr(callee) if matches!(&**callee, a::Expr::Ident(id) if id.sym.starts_with("__thaw_using_end")))
}

/// Before evaluating `e`: an anonymous class gets its NamedEvaluation name up front (its static elements see it).
fn hint_class_name(it: &mut Interp, e: &a::Expr, name: &str) {
    match e {
        a::Expr::Paren(p) => hint_class_name(it, &p.expr, name),
        a::Expr::Class(c) if c.ident.is_none() => {
            it.rt.class_name_hint = Some((c.class.span.lo.0, name.into()));
        }
        _ => {}
    }
}

/// NamedEvaluation for an identifier target (`let x = e`, `x = e`, `x ||= e`, `{x = e}`, `[x = e]`):
/// the value of `e` takes `name` when `e` is an anonymous function definition. Other targets are never named.
fn name_if_anonymous_def(e: &a::Expr, v: &Value, name: &str) {
    if is_anonymous_fn_def(e) {
        name_anonymous_fn(v, name);
    }
}

/// Create or overwrite a data property with explicit attributes (the general form of `put` and
/// `put_hidden`; overwrites every attribute of an existing property).
pub(crate) fn put_with(
    o: &Obj,
    key: &str,
    value: Value,
    writable: bool,
    enumerable: bool,
    configurable: bool,
) {
    let pos = o.position(key);
    let mut props = o.raw_props.borrow_mut();
    match pos.map(|i| &mut props[i]) {
        Some(p) => {
            p.slot = Slot::Data(value);
            p.writable = writable;
            p.enumerable = enumerable;
            p.configurable = configurable;
        }
        None => push_prop(
            o,
            &mut props,
            Prop {
                key: intern_key(key),
                slot: Slot::Data(value),
                enumerable,
                writable,
                configurable,
            },
        ),
    }
}

/// Create or overwrite a non-enumerable, writable data property (builtins).
pub(crate) fn put_hidden(o: &Obj, key: &str, value: Value) {
    let pos = o.position(key);
    let mut props = o.raw_props.borrow_mut();
    match pos.map(|i| &mut props[i]) {
        Some(p) => {
            p.slot = Slot::Data(value);
            p.enumerable = false;
        }
        None => push_prop(
            o,
            &mut props,
            Prop {
                key: intern_key(key),
                slot: Slot::Data(value),
                enumerable: false,
                writable: true,
                configurable: true,
            },
        ),
    }
}

pub(crate) fn define_accessor(
    o: &Obj,
    key: &str,
    get: Option<Value>,
    set: Option<Value>,
    enumerable: bool,
) {
    let pos = o.position(key);
    let mut props = o.raw_props.borrow_mut();
    match pos.map(|i| &mut props[i]) {
        Some(p) => {
            if let Slot::Accessor { get: g, set: s } = &mut p.slot {
                if get.is_some() {
                    *g = get.map(Box::new);
                }
                if set.is_some() {
                    *s = set.map(Box::new);
                }
            } else {
                p.slot = Slot::Accessor {
                    get: get.map(Box::new),
                    set: set.map(Box::new),
                };
            }
            p.enumerable = enumerable;
        }
        None => push_prop(
            o,
            &mut props,
            Prop {
                key: intern_key(key),
                slot: Slot::Accessor {
                    get: get.map(Box::new),
                    set: set.map(Box::new),
                },
                enumerable,
                writable: true,
                configurable: true,
            },
        ),
    }
}

fn simple_param_names(params: &[a::Pat]) -> Vec<Option<Rc<str>>> {
    params
        .iter()
        .map(|p| match p {
            a::Pat::Ident(id) => Some(Rc::from(&*id.id.sym)),
            _ => None,
        })
        .collect()
}

fn param_mask(names: &[Option<Rc<str>>]) -> u64 {
    names.iter().flatten().fold(0, |m, n| m | name_bit(n))
}

/// Whether the directive prologue of `stmts` holds a Use Strict Directive: a leading string-literal
/// statement whose raw source text (quotes included, no escapes) is exactly `'use strict'` or `"use strict"`.
fn starts_with_use_strict(stmts: &[a::Stmt]) -> bool {
    for s in stmts {
        let a::Stmt::Expr(e) = s else { return false };
        let a::Expr::Lit(a::Lit::Str(x)) = &*e.expr else {
            return false;
        };
        if matches!(x.raw.as_deref(), Some("'use strict'" | "\"use strict\"")) {
            return true;
        }
    }
    false
}

/// Whether a call's callee is the plain identifier `eval` (parenthesized or not): a direct eval when
/// the identifier resolves to the intrinsic `eval`.
pub(crate) fn is_direct_eval(callee: &a::Expr) -> bool {
    match callee {
        a::Expr::Ident(i) => &*i.sym == "eval",
        a::Expr::Paren(p) => is_direct_eval(&p.expr),
        _ => false,
    }
}

/// `(new.target allowed, inside a class field initializer)` for a direct eval in `scope`: the nearest
/// non-arrow frame decides.
/// Whether the nearest non-arrow function frame is a derived class constructor (`super()` is legal in eval there).
fn eval_super_call(scope: &Scope) -> bool {
    let mut cur = Some(scope);
    while let Some(s) = cur {
        let kind = s.kind.get();
        if kind & (SK_FIELD | SK_FUNC) != 0 {
            return kind & SK_FUNC != 0 && s.vars.borrow().get("%superctor").is_some();
        }
        cur = s.parent.as_deref();
    }
    false
}

/// A call's callee seen through parentheses when it is a member reference (`(a.b)()`, `(a?.b)()`, `(super.m)()`):
/// the call keeps the reference's base as `this`. Any other callee comes back as it is.
pub(crate) fn reference_callee(callee: &a::Expr) -> &a::Expr {
    let mut e = callee;
    while let a::Expr::Paren(p) = e {
        e = &p.expr;
    }
    match e {
        a::Expr::Member(_) | a::Expr::SuperProp(_) => e,
        a::Expr::OptChain(oc) if matches!(&*oc.base, a::OptChainBase::Member(_)) => e,
        _ => callee,
    }
}

/// The private names (source form) the classes around `scope` declare: every class scope binds `%pk:<name>` (or
/// `%pn:<name>` for an `accessor`) per private name.
fn eval_private_names(scope: &Scope) -> Vec<String> {
    let mut names = Vec::new();
    let mut cur = Some(scope);
    while let Some(s) = cur {
        for (key, _) in s.vars.borrow().list.iter() {
            if let Some(n) = key
                .strip_prefix("%pk:")
                .or_else(|| key.strip_prefix("%pn:"))
            {
                names.push(private_names::source_name(n).to_string());
            }
        }
        cur = s.parent.as_deref();
    }
    names
}

fn eval_frame_flags(scope: &Scope) -> (bool, bool) {
    let mut cur = Some(scope);
    while let Some(s) = cur {
        let kind = s.kind.get();
        if kind & SK_FIELD != 0 {
            return (true, true);
        }
        if kind & SK_FUNC != 0 {
            return (true, false);
        }
        cur = s.parent.as_deref();
    }
    (false, false)
}

/// The scope a sloppy `var` or function of eval code lands in: the nearest function frame or global scope.
fn var_target(scope: &Rc<Scope>) -> Rc<Scope> {
    let mut cur = scope.clone();
    while cur.kind.get() & SK_VAR == 0 {
        match cur.parent.clone() {
            Some(p) => cur = p,
            None => break,
        }
    }
    cur
}

/// Whether a lexical binding `name` is visible from `scope` up to and including `target`: a sloppy eval
/// `var` of that name is then an early error.
fn lexical_between(scope: &Rc<Scope>, target: &Rc<Scope>, name: &str) -> bool {
    let mut cur: &Scope = scope;
    loop {
        if cur.with.is_none()
            && cur
                .vars
                .borrow()
                .get(name)
                .is_some_and(|b| b.origin == Origin::Lexical)
        {
            return true;
        }
        if std::ptr::eq(cur, &**target) {
            return false;
        }
        match cur.parent.as_deref() {
            Some(p) => cur = p,
            None => return false,
        }
    }
}

fn hoisted_names(stmts: &[a::Stmt]) -> Vec<Rc<str>> {
    let h = hoist_info(stmts, &[]);
    let mut names = h.vars;
    names.extend(h.annexb);
    names
}

/// What a function body, script or eval text declares in its variable scope.
#[derive(Default)]
struct Hoist {
    /// `var` names and top-level function declarations.
    vars: Vec<Rc<str>>,
    /// Annex B.3.3 names: block-level functions that also get a `var` binding, minus the `vars`.
    annexb: Vec<Rc<str>>,
    /// `span.lo` of each block-level function declaration that assigns its var binding when evaluated
    /// (replacing it with `var f` would be no early error and `f` is not a parameter name).
    eligible: Vec<u32>,
}

/// `hoisted_names` with the Annex B.3.3 conflict rules (`params`: the parameter names of a function).
fn hoist_info(stmts: &[a::Stmt], params: &[Rc<str>]) -> Hoist {
    struct Hoister<'a> {
        out: Hoist,
        top_lex: Vec<Rc<str>>,
        params: &'a [Rc<str>],
        /// the lexical names of each enclosing block-like scope, innermost last
        stack: Vec<Vec<Rc<str>>>,
    }
    fn names_of(p: &a::Pat) -> Vec<Rc<str>> {
        let mut names = Names(Vec::new());
        p.visit_with(&mut names);
        names.0.iter().map(|n| Rc::from(n.as_str())).collect()
    }
    fn decl_names(v: &a::VarDecl) -> Vec<Rc<str>> {
        if matches!(v.kind, a::VarDeclKind::Var) {
            return Vec::new();
        }
        v.decls.iter().flat_map(|d| names_of(&d.name)).collect()
    }
    /// The lexical names of a statement list: let/const/class and (block-level) functions.
    fn block_lex(stmts: &[a::Stmt]) -> Vec<Rc<str>> {
        let mut out = lexical_names(stmts);
        for s in stmts {
            if let a::Stmt::Decl(a::Decl::Fn(f)) = s {
                out.push(Rc::from(&*f.ident.sym));
            }
        }
        out
    }
    impl Hoister<'_> {
        fn scoped(&mut self, names: Vec<Rc<str>>, f: impl FnOnce(&mut Self)) {
            self.stack.push(names);
            f(self);
            self.stack.pop();
        }
        fn known(&self, name: &str) -> bool {
            self.out
                .vars
                .iter()
                .chain(&self.out.annexb)
                .any(|k| **k == *name)
        }
    }
    impl Visit for Hoister<'_> {
        fn visit_function(&mut self, _: &a::Function) {}
        fn visit_arrow_expr(&mut self, _: &a::ArrowExpr) {}
        fn visit_class(&mut self, _: &a::Class) {}
        fn visit_block_stmt(&mut self, n: &a::BlockStmt) {
            self.scoped(block_lex(&n.stmts), |h| n.visit_children_with(h));
        }
        fn visit_switch_stmt(&mut self, n: &a::SwitchStmt) {
            let names = n.cases.iter().flat_map(|c| block_lex(&c.cons)).collect();
            self.scoped(names, |h| n.visit_children_with(h));
        }
        fn visit_for_stmt(&mut self, n: &a::ForStmt) {
            let names = match &n.init {
                Some(a::VarDeclOrExpr::VarDecl(v)) => decl_names(v),
                _ => Vec::new(),
            };
            self.scoped(names, |h| n.visit_children_with(h));
        }
        fn visit_for_in_stmt(&mut self, n: &a::ForInStmt) {
            let names = match &n.left {
                a::ForHead::VarDecl(v) => decl_names(v),
                _ => Vec::new(),
            };
            self.scoped(names, |h| n.visit_children_with(h));
        }
        fn visit_for_of_stmt(&mut self, n: &a::ForOfStmt) {
            let names = match &n.left {
                a::ForHead::VarDecl(v) => decl_names(v),
                _ => Vec::new(),
            };
            self.scoped(names, |h| n.visit_children_with(h));
        }
        // B.3.5: a simple catch parameter does not conflict with a block function of the same name
        fn visit_catch_clause(&mut self, n: &a::CatchClause) {
            let names = match &n.param {
                Some(p) if !matches!(p, a::Pat::Ident(_)) => names_of(p),
                _ => Vec::new(),
            };
            self.scoped(names, |h| n.visit_children_with(h));
        }
        // `if (x) function f() {}`: the declaration sits in an implicit block of its own
        fn visit_if_stmt(&mut self, n: &a::IfStmt) {
            self.scoped(Vec::new(), |h| n.visit_children_with(h));
        }
        fn visit_fn_decl(&mut self, n: &a::FnDecl) {
            let name: Rc<str> = Rc::from(&*n.ident.sym);
            if self.stack.is_empty() {
                if !self.out.vars.contains(&name) {
                    self.out.annexb.retain(|k| *k != name);
                    self.out.vars.push(name);
                }
                return;
            }
            // B.3.3 covers plain function declarations only: a generator or async one stays block-scoped
            if n.function.is_generator || n.function.is_async {
                return;
            }
            let outer = &self.stack[..self.stack.len() - 1];
            let conflict = self.top_lex.contains(&name)
                || self.params.contains(&name)
                || outer.iter().any(|names| names.contains(&name));
            if conflict {
                return;
            }
            self.out.eligible.push(n.function.span.lo.0);
            if !self.known(&name) {
                self.out.annexb.push(name);
            }
        }
        fn visit_var_decl(&mut self, n: &a::VarDecl) {
            if matches!(n.kind, a::VarDeclKind::Var) {
                for d in &n.decls {
                    for name in names_of(&d.name) {
                        if !self.out.vars.contains(&name) {
                            self.out.annexb.retain(|k| *k != name);
                            self.out.vars.push(name);
                        }
                    }
                }
            }
            n.visit_children_with(self);
        }
    }
    let mut h = Hoister {
        out: Hoist::default(),
        top_lex: lexical_names(stmts),
        params,
        stack: Vec::new(),
    };
    stmts.visit_with(&mut h);
    h.out
}

/// The names bound by the top-level `let`/`const`/`class` of `stmts` (destructuring included).
fn lexical_names(stmts: &[a::Stmt]) -> Vec<Rc<str>> {
    let mut out = Vec::new();
    for s in stmts {
        match s {
            a::Stmt::Decl(a::Decl::Var(v)) if !matches!(v.kind, a::VarDeclKind::Var) => {
                for d in &v.decls {
                    let mut names = Names(Vec::new());
                    d.name.visit_with(&mut names);
                    out.extend(names.0.iter().map(|n| Rc::from(n.as_str())));
                }
            }
            a::Stmt::Decl(a::Decl::Class(c)) => out.push(Rc::from(&*c.ident.sym)),
            _ => {}
        }
    }
    out
}

/// The identifiers a binding pattern declares.
struct Names(Vec<String>);
impl Visit for Names {
    fn visit_binding_ident(&mut self, n: &a::BindingIdent) {
        self.0.push(n.id.sym.to_string());
    }
    fn visit_assign_pat_prop(&mut self, n: &a::AssignPatProp) {
        self.0.push(n.key.id.sym.to_string());
    }
    fn visit_prop_name(&mut self, _: &a::PropName) {}
    fn visit_expr(&mut self, _: &a::Expr) {}
}

/// Declare every `var` in `stmts` (not crossing function boundaries) as `undefined` in `scope`.
/// An expression without its enclosing parentheses.
fn unparen(mut e: &a::Expr) -> &a::Expr {
    while let a::Expr::Paren(p) = e {
        e = &p.expr;
    }
    e
}

fn hoist_vars(stmts: &[a::Stmt], scope: &Rc<Scope>) {
    declare_hoisted(&hoisted_names(stmts), scope);
}

fn declare_hoisted(names: &[Rc<str>], scope: &Rc<Scope>) {
    for name in names {
        scope.declare_if_absent(name);
    }
}

// Every `src/*_tests.rs` gets a plain `#[cfg(test)] mod <name>;` from build.rs: adding a test module means
// only adding the file. A module that needs another cfg or `#[path]` is declared by hand below (the
// generator skips any name declared here).
#[cfg(test)]
include!(concat!(env!("OUT_DIR"), "/test_mods.rs"));

#[cfg(all(test, unix))]
mod fs_tests;
#[cfg(all(test, target_os = "linux"))]
mod leak_audit_tests;
#[cfg(all(test, unix))]
mod node_twin_rest_tests;
#[cfg(all(test, target_os = "linux"))]
mod symbol_sweep_tests;
#[cfg(test)]
mod tests;

impl Interp {
    /// Empties every object and scope reachable from this realm's roots, breaking the Rc cycles among them
    /// (prototype <-> constructor, global scope <-> closures) so the realm's memory is freed on drop.
    /// Values still referenced from outside keep their memory but read as empty objects.
    pub(crate) fn teardown(&mut self) {
        crate::mem_trace::mem_trace_report("teardown-before");
        crate::mem_trace::mem_trace_census_report("census");
        // Contexts this realm made die with it; their script scopes are cleared, the sandboxes are the host's.
        for slot in vm::take_owned(self.realm_id).iter_mut() {
            if let Some(r) = slot.realm_mut() {
                r.interp.teardown();
                if let Some(script) = r.script.take() {
                    if let Ok(mut vars) = script.vars.try_borrow_mut() {
                        vars.list.clear();
                        vars.index = None;
                    }
                }
            }
        }
        let mut seen_objs: std::collections::HashSet<*const ObjData> = Default::default();
        let mut seen_scopes: std::collections::HashSet<*const Scope> = Default::default();
        // addresses of the objects this walk emptied: tables that name objects by address forget them
        let mut cleared: std::collections::HashSet<usize> = Default::default();
        // the symbols this realm made stay alive (shared), but their native pins are forgotten as before
        for id in &self.symbols_made {
            if let Some(s) = symbol_table::peek_id(*id) {
                cleared.insert(Rc::as_ptr(&s) as usize);
            }
        }
        for o in &self.vm_shared {
            seen_objs.insert(Rc::as_ptr(o));
        }
        // the classes the package realms share belong to every realm that reads them: this realm's teardown must not
        // empty them (nor the scopes their methods close over) while another realm still uses them
        for o in self.shared_global_objects() {
            seen_objs.insert(Rc::as_ptr(&o));
        }
        // the prototype the thread's symbols inherit from stays intact for the other Interps that use them
        if let Some(p) = symbol_table::shared_proto() {
            seen_objs.insert(Rc::as_ptr(&p));
        }
        let mut objs: Vec<Obj> = vec![
            self.object_proto.clone(),
            self.function_proto.clone(),
            self.array_proto.clone(),
            self.string_proto.clone(),
            self.regexp_proto.clone(),
            self.number_proto.clone(),
            self.bool_proto.clone(),
            self.global_object.clone(),
        ];
        objs.extend(self.symbol_ctor.take());
        objs.extend(self.symbol_registry.take());
        objs.extend(self.rt.arraybuffer_proto.take());
        objs.extend(self.rt.sharedarraybuffer_proto.take());
        objs.extend(self.rt.typed_base_proto.take());
        objs.append(&mut self.rt.typed_protos);
        self.rt.push_object_roots(&mut objs);
        for v in self.callback_values.drain().map(|(_, v)| v) {
            if let Value::Object(o) = v {
                objs.push(o);
            }
        }
        // Caches the walk cannot reach through objects: class data holds scopes and values, cached template
        // strings are values, and the function cache keeps every function's class alive.
        for v in self.tpl_cache.drain().map(|(_, v)| v) {
            if let Value::Object(o) = v {
                objs.push(o);
            }
        }
        let mut scopes: Vec<Rc<Scope>> = vec![self.global.clone()];
        for def in self.fn_cache.drain().map(|(_, d)| d) {
            if let Some(class) = &def.class {
                scopes.push(class.field_scope.clone());
                if let Some(Value::Object(o)) = &class.parent {
                    objs.push(o.clone());
                }
            }
        }
        // Work list instead of recursion: deep prototype or scope chains cannot overflow the stack.
        loop {
            if let Some(sc) = scopes.pop() {
                if !seen_scopes.insert(Rc::as_ptr(&sc)) {
                    continue;
                }
                if let Some(p) = &sc.parent {
                    scopes.push(p.clone());
                }
                if let Some(w) = &sc.with {
                    objs.push(w.clone());
                }
                if let Ok(mut vars) = sc.vars.try_borrow_mut() {
                    let list = std::mem::take(&mut vars.list);
                    vars.index = None;
                    for (_, b) in &list {
                        if let Value::Object(o) = &b.value {
                            objs.push(o.clone());
                        }
                    }
                }
                if let Ok(mut t) = sc.this_val.try_borrow_mut() {
                    if let Some(Value::Object(o)) = t.take() {
                        objs.push(o);
                    }
                }
                continue;
            }
            let Some(o) = objs.pop() else { break };
            if !seen_objs.insert(Rc::as_ptr(&o)) {
                continue;
            }
            // symbols belong to the thread, not this realm: they are never emptied (symbol_table.rs)
            if matches!(&*o.kind.borrow(), Kind::Symbol { .. }) {
                continue;
            }
            cleared.insert(Rc::as_ptr(&o) as usize);
            let props = o
                .raw_props
                .try_borrow_mut()
                .map(|mut p| std::mem::take(&mut *p))
                .unwrap_or_default();
            for p in &props {
                match &p.slot {
                    Slot::Data(Value::Object(v)) => objs.push(v.clone()),
                    Slot::Accessor { get, set } => {
                        for v in [get, set].into_iter().flatten() {
                            if let Value::Object(v) = &**v {
                                objs.push(v.clone());
                            }
                        }
                    }
                    Slot::LazyProto { parent, .. } => objs.push(parent.clone()),
                    Slot::Data(_) => {}
                }
            }
            drop(props);
            if let Ok(mut i) = o.raw_props.index.try_borrow_mut() {
                *i = None;
            }
            if let Ok(mut p) = o.proto.try_borrow_mut() {
                objs.extend(p.take());
            }
            let kind = o
                .kind
                .try_borrow_mut()
                .ok()
                .map(|mut k| std::mem::replace(&mut *k, Kind::Plain));
            match kind {
                Some(Kind::Array(vs)) => {
                    for v in vs {
                        if let Value::Object(v) = v {
                            objs.push(v);
                        }
                    }
                }
                Some(Kind::Closure { scope, .. }) => scopes.push(scope),
                Some(Kind::Wrapper(Value::Object(v))) => objs.push(v),
                _ => {}
            }
        }

        crate::napi_graph::forget_objects(&cleared);
        crate::napi_symbols::forget_objects(&cleared);
        gc_registry::sweep_stale();
        crate::mem_trace::mem_trace_report("teardown-after");
    }
}

impl Drop for Interp {
    fn drop(&mut self) {
        ipc::forget_realm(self.realm_id);
        crate::atomics::forget_realm(self.realm_id);
        host::native_async_hooks_release(self as *mut Interp);
        self.teardown();
    }
}

/// `{ __proto__: v }` (identifier or string key, not computed): an object or null becomes the literal's prototype,
/// anything else is ignored, and no key is created. Returns whether `key` was that entry. Out of line so the
/// (recursion-deep) `eval` frame does not grow.
#[inline(never)]
fn literal_proto_entry(obj: &Obj, key: &a::PropName, name: &str, v: &Value) -> bool {
    if name != "__proto__" || matches!(key, a::PropName::Computed(_)) {
        return false;
    }
    match v {
        Value::Object(proto) if !is_symbol_object(v) => {
            *obj.proto.borrow_mut() = Some(proto.clone())
        }
        Value::Null => *obj.proto.borrow_mut() = None,
        _ => {}
    }
    true
}

#[cfg(test)]
mod host_symbol_tests {
    use super::*;

    extern "C" fn marker() {}

    #[test]
    fn registered_table_wins_and_unknown_names_fall_back_to_dlsym() {
        let address = marker as extern "C" fn() as *const std::ffi::c_void;
        let table: &'static [HostSymbol] = Box::leak(Box::new([
            HostSymbol {
                name: c"thaw_test_host_symbol".as_ptr(),
                address,
            },
            HostSymbol {
                name: c"thaw_test_absent_symbol".as_ptr(),
                address: std::ptr::null(),
            },
        ]));
        unsafe { thaw_tjs_register_host_symbols(table.as_ptr(), table.len()) };
        assert_eq!(host_symbol(c"thaw_test_host_symbol").cast_const(), address);
        assert!(host_symbol(c"thaw_test_absent_symbol").is_null());
        assert!(!host_symbol(c"malloc").is_null());
    }
}
