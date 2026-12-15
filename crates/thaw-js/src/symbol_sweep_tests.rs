//! The id table's sweep (`symbol_table::sweep`): symbols nothing needs are freed, symbols something needs stay, a
//! symbol whose native text was issued stays for good, and a freed id never names another symbol.
//! Run once more with `THAW_SYMBOL_SWEEP_VERIFY=1` (aborts if a swept symbol is looked up later).
use super::*;
use crate::symbol_table::{by_unique_wire, mark_crossed, sweep, table_len, unique_wire};

fn run(it: &mut Interp, src: &str) -> Value {
    match it.run(src) {
        Ok(v) => v,
        Err(_) => panic!("script threw: {src}"),
    }
}

fn text(it: &mut Interp, src: &str) -> String {
    let v = run(it, src);
    it.to_str(&v).to_string()
}

fn symbol_id(v: &Value) -> u64 {
    match v {
        Value::Object(o) => match &*o.kind.borrow() {
            Kind::Symbol { id, .. } => *id,
            _ => panic!("not a symbol"),
        },
        _ => panic!("not a symbol"),
    }
}

/// Table entries the realm itself needs (well-known symbols, registry); a loose bound for "nothing leaked".
const BASELINE: usize = 80;

#[test]
fn unreferenced_symbols_are_swept() {
    crate::gc::no_auto();
    let mut it = Interp::new();
    run(&mut it, "for (let i = 0; i < 20000; i++) Symbol('x');");
    sweep();
    assert!(table_len() < BASELINE, "table kept {} symbols", table_len());
}

#[test]
fn symbols_something_holds_are_kept() {
    crate::gc::no_auto();
    let mut it = Interp::new();
    run(
        &mut it,
        "globalThis.m = new Map(); m.set(Symbol('mapkey'), 1);
         globalThis.f = (() => { const s = Symbol('closure'); return () => s; })();
         globalThis.o = {}; o[Symbol('prop')] = 2;
         globalThis.arr = [Symbol('arr')];
         globalThis.w = new WeakMap(); w.set(Symbol('weak'), 3);
         Symbol.for('registered');
         class C { static [Symbol('static')] = 4; [Symbol('method')]() {} }
         globalThis.C = C;
         for (let i = 0; i < 20000; i++) Symbol('churn');",
    );
    sweep();
    let out = text(
        &mut it,
        "[[...m.keys()][0].description, f().description, Reflect.ownKeys(o)[0].description,
          arr[0].description, Symbol.keyFor(Symbol.for('registered')),
          Object.getOwnPropertySymbols(C)[0].description,
          Object.getOwnPropertySymbols(C.prototype)[0].description,
          Object.getOwnPropertyNames(Object.getOwnPropertyDescriptors(o)).length,
          Object.getOwnPropertySymbols(Object.getOwnPropertyDescriptors(o))[0].description].join(',')",
    );
    assert_eq!(
        out,
        "mapkey,closure,prop,arr,registered,static,method,0,prop"
    );
    // the held ones stay, the weak-key-only one and the churn go
    assert!(table_len() < BASELINE, "table kept {} symbols", table_len());
}

#[test]
fn a_crossed_symbol_is_never_swept_and_its_text_decodes() {
    crate::gc::no_auto();
    let mut it = Interp::new();
    let crossed = run(&mut it, "Symbol('crossed')");
    let plain = run(&mut it, "Symbol('plain')");
    let (crossed_id, plain_id) = (symbol_id(&crossed), symbol_id(&plain));
    let desc = Some("crossed");
    let (crossed_text, plain_text) = (
        unique_wire(crossed_id, desc),
        unique_wire(plain_id, Some("plain")),
    );
    if let Value::Object(o) = &crossed {
        mark_crossed(o);
    }
    drop((crossed, plain));
    run(&mut it, "for (let i = 0; i < 20000; i++) Symbol('churn');");
    sweep();
    let back = by_unique_wire(&crossed_text).expect("a crossed symbol survives the sweep");
    assert_eq!(symbol_id(&Value::Object(back)), crossed_id);
    // a swept symbol's text names nothing, and no new symbol takes its id
    assert!(by_unique_wire(&plain_text).is_none());
    let fresh = symbol_id(&run(&mut it, "Symbol('fresh')"));
    assert!(fresh > plain_id && fresh > crossed_id);
}

#[test]
fn a_keyed_symbol_survives_until_its_object_dies() {
    crate::gc::no_auto();
    let mut it = Interp::new();
    run(
        &mut it,
        "globalThis.o = {}; o[Symbol('keyed')] = 1; for (let i = 0; i < 20000; i++) Symbol('x');",
    );
    sweep();
    assert_eq!(
        text(&mut it, "Reflect.ownKeys(o).map(String).join()"),
        "Symbol(keyed)"
    );
    run(&mut it, "delete globalThis.o;");
    it.collect_cycles();
    sweep();
    assert!(table_len() < BASELINE, "table kept {} symbols", table_len());
}

/// `Symbol()` in a loop no longer grows the table (it kept ~550 bytes per symbol before the sweep): the size stays
/// within one sweep window, however many symbols were made. (The cli test `symbol_crossing_costs_are_bounded`
/// measures the process RSS; this one is deterministic.)
#[test]
fn symbols_in_a_loop_stay_within_one_sweep_window() {
    crate::gc::no_auto();
    let mut it = Interp::new();
    run(&mut it, "for (let i = 0; i < 400000; i++) Symbol('x');");
    let size = table_len();
    let window = 4096.max(crate::gc_registry::counts().0);
    assert!(
        size <= window + BASELINE,
        "400000 Symbol() calls left {size} table entries"
    );
}

/// Worst case for the sweep's amortisation: a large live heap and a stream of short-lived symbols. The number of
/// sweeps stays logarithmic-or-better (each waits for as many new symbols as there are live objects) and the time
/// is within a small factor of the table without any sweep (printed with `--nocapture`).
#[test]
fn sweeps_stay_amortised_with_a_large_live_heap() {
    crate::gc::no_auto();
    let heap = 300_000;
    let symbols = 1_000_000;
    let timed = |auto: bool| {
        crate::symbol_table::NO_AUTO_SWEEP.with(|f| f.set(!auto));
        let mut it = Interp::new();
        run(
            &mut it,
            &format!("globalThis.keep = []; for (let i = 0; i < {heap}; i++) keep.push({{ i }});"),
        );
        let sweeps = crate::symbol_table::sweeps_run();
        let start = std::time::Instant::now();
        run(
            &mut it,
            &format!("for (let i = 0; i < {symbols}; i++) Symbol('x');"),
        );
        (start.elapsed(), crate::symbol_table::sweeps_run() - sweeps)
    };
    let (without, _) = timed(false);
    let (with, sweeps) = timed(true);
    eprintln!("{symbols} Symbol() with {heap} live objects: {without:?} without sweep, {with:?} with {sweeps} sweeps");
    assert!(sweeps <= 12, "{sweeps} sweeps");
    assert!(
        with < without * 2 + std::time::Duration::from_secs(2),
        "{with:?} vs {without:?}"
    );
}

/// A symbol compiled code made and passed to thaw-js once is held weakly by its text: the same text names the same
/// symbol while anything holds it, and it is swept once nothing does.
#[test]
fn native_made_symbols_are_cached_weakly() {
    crate::gc::no_auto();
    let mut it = Interp::new();
    run(&mut it, "globalThis.a = __thaw_symbol_by_wire('\u{3}9000001:nat'); globalThis.b = __thaw_symbol_by_wire('\u{3}9000001:nat');");
    assert_eq!(
        text(
            &mut it,
            "[a === b, typeof a, a.description, String(a)].join()"
        ),
        "true,symbol,nat,Symbol(nat)"
    );
    let held = text(&mut it, "a === __thaw_symbol_by_wire('\u{3}9000001:nat')");
    assert_eq!(held, "true");
    run(
        &mut it,
        "for (let i = 0; i < 20000; i++) __thaw_symbol_by_wire('\u{3}' + (9100000 + i) + ':x');",
    );
    sweep();
    assert!(
        table_len() < BASELINE + 2,
        "table kept {} symbols",
        table_len()
    );
    assert_eq!(
        text(&mut it, "a === __thaw_symbol_by_wire('\u{3}9000001:nat')"),
        "true"
    );
}
