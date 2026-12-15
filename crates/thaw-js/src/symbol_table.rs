//! Symbol identity for one OS thread. Every Interp on the thread shares these tables: a registry package
//! or subpath is its own Interp, and objects cross between them as the same Rc. A symbol-keyed property is
//! stored under `@@sym:<id>`, so an id must name the same symbol in every Interp that reads the property.
//! Objects cross OS threads only by structured clone, which ignores symbols, so each thread keeps its own
//! tables.
//!
//! Symbols are never freed on this thread: `BY_ID` holds each one strongly, since `getOwnPropertySymbols`
//! must still return a symbol whose key an object keeps. That is one record per `Symbol()` call for the life
//! of the thread. ponytail: weak entries would drop a symbol an object still keys by, add a key-side table
//! when this record growth matters.

use crate::*;
use std::cell::RefCell;
use std::collections::HashMap;

/// The well-known symbol names, in the order `Symbol` exposes them.
pub(crate) const WELL_KNOWN_NAMES: [&str; 15] = [
    "iterator",
    "asyncIterator",
    "hasInstance",
    "toPrimitive",
    "toStringTag",
    "species",
    "isConcatSpreadable",
    "match",
    "matchAll",
    "replace",
    "search",
    "split",
    "unscopables",
    "dispose",
    "asyncDispose",
];

/// The last symbol id handed out. One counter for the process: the id table moves between OS threads at a coroutine
/// hand-off (`take_tables`), so a per-thread counter would give a symbol made on the other thread an id the table
/// already holds, and its `@@sym:<id>` key would alias that symbol's properties. Ids are never reused.
static LAST_ID: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

thread_local! {
    /// Every symbol by id, so an id from any Interp of this thread resolves to its symbol.
    static BY_ID: RefCell<HashMap<u64, Obj>> = RefCell::new(HashMap::new());
    /// The well-known symbols, made once per thread on first use.
    static WELL_KNOWN: RefCell<Vec<Obj>> = const { RefCell::new(Vec::new()) };
    /// Prototype the well-known symbols were made with (the first realm's `Symbol.prototype`).
    static WELL_KNOWN_PROTO: RefCell<Option<Obj>> = const { RefCell::new(None) };
    /// The `Symbol.for` registry of the host realms on this thread.
    static REGISTRY: RefCell<Option<Obj>> = const { RefCell::new(None) };
}

/// A new symbol with `desc`, under a fresh id of this thread: `(id, symbol)`.
pub(crate) fn new_symbol(proto: Obj, desc: Option<Rc<str>>) -> (u64, Obj) {
    let id = LAST_ID.fetch_add(1, std::sync::atomic::Ordering::Relaxed) + 1;
    let o = new_obj(
        Some(proto),
        Kind::Symbol {
            id,
            desc: desc.clone(),
        },
    );
    put_hidden(
        &o,
        "description",
        desc.map_or(Value::Undefined, |d| Value::Str(d.into())),
    );
    BY_ID.with(|m| m.borrow_mut().insert(id, o.clone()));
    (id, o)
}

/// Ids in a unique symbol's native wire text are `CROSSED_BASE + id` (the native counter counts up from 1 and never
/// reaches it), so a text made here and a text made by native code never name the same symbol.
const CROSSED_BASE: u64 = 1 << 62;

/// The native wire text of the unique symbol `id`: `\u{3}<CROSSED_BASE + id>[:description]`. Derived from the id alone,
/// so a symbol that crosses to native code costs no table entry.
pub(crate) fn unique_wire(id: u64, desc: Option<&str>) -> String {
    let mut text = format!("\u{3}{}", CROSSED_BASE + id);
    if let Some(desc) = desc {
        text.push(':');
        text.push_str(desc);
    }
    text
}

/// The symbol a text made by `unique_wire` names (`None` for any other text, including native-made ones).
pub(crate) fn by_unique_wire(text: &str) -> Option<Obj> {
    let digits = text.strip_prefix('\u{3}')?;
    let end = digits.find(':').unwrap_or(digits.len());
    let n: u64 = digits[..end].parse().ok()?;
    by_id(n.checked_sub(CROSSED_BASE).filter(|id| *id > 0)?)
}

/// The symbol an id names, from any Interp of this thread.
/// `try_with`: teardown may run while the thread's locals are destroyed (see `shared_proto`).
pub(crate) fn by_id(id: u64) -> Option<Obj> {
    BY_ID
        .try_with(|m| m.borrow().get(&id).cloned())
        .ok()
        .flatten()
}

/// This thread's symbol tables, moved out at a coroutine hand-off (`host::park_host_tls`) so the thread taking control
/// resolves a symbol key (`@@sym:<id>`) to its symbol, finds the same well-known symbols and shares one `Symbol.for`
/// registry, as the giving thread did.
pub(crate) struct Tables {
    by_id: HashMap<u64, Obj>,
    well_known: Vec<Obj>,
    proto: Option<Obj>,
    registry: Option<Obj>,
}

pub(crate) fn take_tables() -> Tables {
    Tables {
        by_id: BY_ID.with(|m| std::mem::take(&mut *m.borrow_mut())),
        well_known: WELL_KNOWN.with(|w| std::mem::take(&mut *w.borrow_mut())),
        proto: WELL_KNOWN_PROTO.with(|p| p.borrow_mut().take()),
        registry: REGISTRY.with(|r| r.borrow_mut().take()),
    }
}

/// Puts back tables from `take_tables`; the ones they replace are empty (the other thread parked them).
pub(crate) fn restore_tables(tables: Tables) {
    drop(BY_ID.with(|m| m.replace(tables.by_id)));
    drop(WELL_KNOWN.with(|w| w.replace(tables.well_known)));
    drop(WELL_KNOWN_PROTO.with(|p| p.replace(tables.proto)));
    drop(REGISTRY.with(|r| r.replace(tables.registry)));
}

/// The well-known symbols in `WELL_KNOWN_NAMES` order, made on first call with `proto` as their prototype.
pub(crate) fn well_known(proto: &Obj) -> Vec<Obj> {
    WELL_KNOWN.with(|w| {
        let mut w = w.borrow_mut();
        if w.is_empty() {
            WELL_KNOWN_PROTO.with(|p| *p.borrow_mut() = Some(proto.clone()));
            for name in WELL_KNOWN_NAMES {
                let (_, o) = new_symbol(proto.clone(), Some(format!("Symbol.{name}").into()));
                w.push(o);
            }
        }
        w.clone()
    })
}

/// Whether `sym` is one of the well-known symbols of this thread.
pub(crate) fn is_well_known(sym: &Obj) -> bool {
    WELL_KNOWN.with(|w| w.borrow().iter().any(|s| Rc::ptr_eq(s, sym)))
}

/// The prototype the shared symbols inherit from. Teardown leaves it alone, since symbols use it.
/// `try_with`: an Interp dropped while the thread's locals are being destroyed must not panic here.
pub(crate) fn shared_proto() -> Option<Obj> {
    WELL_KNOWN_PROTO
        .try_with(|p| p.borrow().clone())
        .ok()
        .flatten()
}

/// The `Symbol.for` registry of this thread's host realms.
pub(crate) fn registry() -> Obj {
    REGISTRY.with(|r| {
        r.borrow_mut()
            .get_or_insert_with(|| new_obj(None, Kind::Plain))
            .clone()
    })
}

/// The key `sym` is registered under in `registry`, if any.
pub(crate) fn key_in_registry(registry: &Obj, sym: &Obj) -> Option<Rc<str>> {
    registry
        .raw_props
        .borrow()
        .iter()
        .find_map(|p| match &p.slot {
            Slot::Data(Value::Object(o)) if Rc::ptr_eq(o, sym) => Some(p.key.clone()),
            _ => None,
        })
}
