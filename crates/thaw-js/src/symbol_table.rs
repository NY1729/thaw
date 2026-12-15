//! Symbol identity for one OS thread. Every Interp on the thread shares these tables: a registry package
//! or subpath is its own Interp, and objects cross between them as the same Rc. A symbol-keyed property is
//! stored under `@@sym:<id>`, so an id must name the same symbol in every Interp that reads the property.
//! Objects cross OS threads only by structured clone, which ignores symbols, so each thread keeps its own
//! tables.
//!
//! `BY_ID` holds each symbol strongly, since `getOwnPropertySymbols` must still return a symbol whose key an object
//! keeps. A sweep (`sweep`, run when the table has doubled) frees the symbols nothing else needs: the table holds the
//! only reference, no live object has a `@@sym:<id>` key, and the symbol never crossed to compiled code. Ids are never
//! reused, so a stale `@@sym:<id>` key or text resolves to nothing, never to another symbol.
//!
//! Remaining bound: a symbol whose native text was issued (`mark_crossed`) is kept for the life of the thread, because
//! compiled code may keep that text forever; it is freed only once native-side finalization exists.
//! `THAW_SYMBOL_SWEEP_VERIFY=1` keeps every swept symbol in a limbo list and aborts if one is looked up later.

use crate::*;
use std::cell::{Cell, RefCell};
use std::collections::{HashMap, HashSet};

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
    let len = BY_ID.with(|m| {
        let mut m = m.borrow_mut();
        m.insert(id, o.clone());
        m.len()
    });
    #[cfg(test)]
    let auto = !NO_AUTO_SWEEP.with(Cell::get);
    #[cfg(not(test))]
    let auto = true;
    if auto && len >= SWEEP_AT.with(Cell::get) {
        sweep();
    }
    (id, o)
}

thread_local! {
    /// The table size at which the next sweep runs: `max(4096, 2 x survivors, live objects)`, so a sweep (which walks
    /// every live object) is paid for by at least as many `Symbol()` calls as there are objects to walk.
    static SWEEP_AT: Cell<usize> = const { Cell::new(MIN_SWEEP) };
    /// With `THAW_SYMBOL_SWEEP_VERIFY=1`: swept symbols are kept here, and `by_id` aborts if one is asked for.
    static LIMBO: RefCell<HashMap<u64, Obj>> = RefCell::new(HashMap::new());
    /// The symbol made for each native-made unique symbol text (`from_wire`), weakly.
    static FROM_TEXT: RefCell<HashMap<Box<str>, std::rc::Weak<ObjData>>> = RefCell::new(HashMap::new());
}

const MIN_SWEEP: usize = 4096;

fn verify() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| std::env::var_os("THAW_SYMBOL_SWEEP_VERIFY").is_some_and(|v| v != "0"))
}

/// Marks `sym` as crossed: its native text was handed to compiled code, so it is never swept.
pub(crate) fn mark_crossed(sym: &Obj) {
    sym.crossed.set(true);
}

/// The ids of the symbols some live object has a property keyed by (`@@sym:<id>`), or `None` when an object's
/// properties are borrowed (mid-mutation: skip this sweep).
fn keyed_ids() -> Option<HashSet<u64>> {
    let mut ids = HashSet::new();
    for o in gc_registry::live_objs() {
        let props = o.raw_props.try_borrow().ok()?;
        for p in props.iter() {
            if let Some(id) = p.key.strip_prefix("@@sym:").and_then(|n| n.parse().ok()) {
                ids.insert(id);
            }
        }
    }
    Some(ids)
}

/// Drops the table's entries for symbols nothing else needs (see the module docs); returns how many.
pub(crate) fn sweep() -> usize {
    #[cfg(test)]
    SWEEPS.with(|s| s.set(s.get() + 1));
    let dropped = match keyed_ids() {
        Some(keyed) => BY_ID.with(|m| {
            let mut m = m.borrow_mut();
            let before = m.len();
            m.retain(|id, sym| {
                let keep = Rc::strong_count(sym) > 1 || sym.crossed.get() || keyed.contains(id);
                if !keep && verify() {
                    LIMBO.with(|l| l.borrow_mut().insert(*id, sym.clone()));
                }
                keep
            });
            before - m.len()
        }),
        None => 0,
    };
    FROM_TEXT.with(|m| m.borrow_mut().retain(|_, sym| sym.strong_count() > 0));
    let survivors = BY_ID.with(|m| m.borrow().len());
    let live = gc_registry::counts().0;
    SWEEP_AT.with(|s| s.set(MIN_SWEEP.max(2 * survivors).max(live)));
    dropped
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
    peek_id(n.checked_sub(CROSSED_BASE).filter(|id| *id > 0)?)
}

/// The live symbol a unique symbol's native text names: this thread's own symbol for a text made by `unique_wire`, else
/// the one symbol per native-made text (made on first use, `proto` its prototype). The per-text table holds the
/// symbols weakly, so a symbol compiled code passed once and then forgot is swept like any other. `None` for a
/// registered (`\u{3}R..`) or non-symbol text.
pub(crate) fn from_wire(text: &str, proto: &Obj) -> Option<Obj> {
    if let Some(sym) = by_unique_wire(text) {
        return Some(sym);
    }
    let digits = text.strip_prefix('\u{3}')?;
    let end = digits.find(':').unwrap_or(digits.len());
    if end == 0 || !digits[..end].bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    if let Some(sym) = FROM_TEXT.with(|m| m.borrow().get(text).and_then(std::rc::Weak::upgrade)) {
        return Some(sym);
    }
    let desc = digits.get(end + 1..).map(Rc::<str>::from);
    let (_, sym) = new_symbol(proto.clone(), desc);
    FROM_TEXT.with(|m| m.borrow_mut().insert(text.into(), Rc::downgrade(&sym)));
    Some(sym)
}

/// The symbol an id names if it is still in the table, with no verification: for callers that may legitimately ask
/// after a symbol was swept (realm teardown, list compaction, decoding a text a program kept).
/// `try_with`: teardown may run while the thread's locals are destroyed (see `shared_proto`).
pub(crate) fn peek_id(id: u64) -> Option<Obj> {
    BY_ID
        .try_with(|m| m.borrow().get(&id).cloned())
        .ok()
        .flatten()
}

/// The symbol a property key `@@sym:<id>` names, from any Interp of this thread. A live object's key must always
/// resolve (the sweep keeps its symbol), so under `THAW_SYMBOL_SWEEP_VERIFY=1` a miss on a swept id aborts.
pub(crate) fn by_id(id: u64) -> Option<Obj> {
    let found = peek_id(id);
    if found.is_none()
        && verify()
        && LIMBO
            .try_with(|l| l.borrow().contains_key(&id))
            .unwrap_or(false)
    {
        eprintln!("thaw-js: THAW_SYMBOL_SWEEP_VERIFY: symbol {id} was swept but is still used");
        std::process::abort();
    }
    found
}

/// This thread's symbol tables, moved out at a coroutine hand-off (`host::park_host_tls`) so the thread taking control
/// resolves a symbol key (`@@sym:<id>`) to its symbol, finds the same well-known symbols and shares one `Symbol.for`
/// registry, as the giving thread did.
pub(crate) struct Tables {
    by_id: HashMap<u64, Obj>,
    well_known: Vec<Obj>,
    proto: Option<Obj>,
    registry: Option<Obj>,
    from_text: HashMap<Box<str>, std::rc::Weak<ObjData>>,
}

pub(crate) fn take_tables() -> Tables {
    Tables {
        by_id: BY_ID.with(|m| std::mem::take(&mut *m.borrow_mut())),
        well_known: WELL_KNOWN.with(|w| std::mem::take(&mut *w.borrow_mut())),
        proto: WELL_KNOWN_PROTO.with(|p| p.borrow_mut().take()),
        registry: REGISTRY.with(|r| r.borrow_mut().take()),
        from_text: FROM_TEXT.with(|m| std::mem::take(&mut *m.borrow_mut())),
    }
}

/// Puts back tables from `take_tables`; the ones they replace are empty (the other thread parked them).
pub(crate) fn restore_tables(tables: Tables) {
    drop(BY_ID.with(|m| m.replace(tables.by_id)));
    drop(WELL_KNOWN.with(|w| w.replace(tables.well_known)));
    drop(WELL_KNOWN_PROTO.with(|p| p.replace(tables.proto)));
    drop(REGISTRY.with(|r| r.replace(tables.registry)));
    drop(FROM_TEXT.with(|m| m.replace(tables.from_text)));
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

/// Entries in this thread's id table (tests).
#[cfg(test)]
pub(crate) fn table_len() -> usize {
    BY_ID.with(|m| m.borrow().len())
}

/// Sweeps run on this thread since it started (tests).
#[cfg(test)]
pub(crate) fn sweeps_run() -> usize {
    SWEEPS.with(Cell::get)
}

#[cfg(test)]
thread_local! {
    static SWEEPS: Cell<usize> = const { Cell::new(0) };
    /// Tests: turn the automatic sweep off, to time the table as it was before the sweep existed.
    pub(crate) static NO_AUTO_SWEEP: Cell<bool> = const { Cell::new(false) };
}
