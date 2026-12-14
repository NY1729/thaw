//! The collector on the thread coroutine backend: cycles made inside coroutine bodies (async functions, generators),
//! which run on their own OS thread there, register into the realm's node registry and are collected with the rest.
//! The registry travels with the control at every hand-off (`host::park_host_tls`). Both backends run the test.
use super::*;

fn run(it: &mut Interp, src: &str) {
    if it.run(src).is_err() {
        panic!("script threw: {src}");
    }
}

#[test]
fn cycles_made_inside_coroutine_bodies_are_collected() {
    crate::gc::no_auto();
    let mut it = Interp::new();
    run(
        &mut it,
        "globalThis.mkAsync = async function () {
           for (let i = 0; i < 300; i++) { const o = {}; o.self = o; o.f = () => o; }
           await null;
           for (let i = 0; i < 300; i++) { const o = {}; o.self = o; o.f = () => o; }
         };
         globalThis.mkGen = function* () {
           for (let i = 0; i < 300; i++) { const o = {}; o.self = o; o.f = () => o; yield i; }
         };",
    );
    it.collect_cycles();
    let base = crate::gc_registry::counts();
    run(
        &mut it,
        "for (let i = 0; i < 20; i++) { mkAsync(); for (const x of mkGen()) {} }",
    );
    assert!(it.run_event_loop().is_ok());
    let grown = crate::gc_registry::counts();
    // (the safe points on a coroutine thread collect on their own under the stress mode, so nothing piles up there)
    assert!(
        std::env::var_os("THAW_JS_GC_STRESS").is_some() || grown.0 > base.0 + 10_000,
        "no garbage made: {base:?} -> {grown:?}"
    );
    it.collect_cycles();
    let after = crate::gc_registry::counts();
    assert!(
        after.0 <= base.0 + 50 && after.1 <= base.1 + 50,
        "garbage cycles survived: {base:?} -> {after:?}"
    );
    crate::gc_registry::check_invariants().unwrap();
}

/// Symbol ids come from one process-wide counter: a symbol made on a coroutine thread must not take the id of one the
/// realm already has (its `@@sym:<id>` key would then alias that symbol's property), and `Symbol.for` is one registry.
#[test]
fn symbols_made_on_coroutine_threads_get_distinct_ids() {
    crate::gc::no_auto();
    let mut it = Interp::new();
    run(
        &mut it,
        "globalThis.result = [];
         const outer = Symbol('outer');
         const reg = Symbol.for('shared');
         globalThis.mk = async function () {
           await null;
           const inner = Symbol('inner');
           const o = { [Symbol.iterator]: 'it', [outer]: 'out' };
           o[inner] = 'in';
           result.push(o[Symbol.iterator], o[outer], o[inner], Reflect.ownKeys(o).length);
           result.push(Symbol.for('shared') === reg, Symbol.for('fresh') === Symbol.for('fresh'));
           globalThis.freshOnThread = Symbol.for('fresh');
         };",
    );
    run(&mut it, "mk();");
    assert!(it.run_event_loop().is_ok());
    run(
        &mut it,
        "result.push(Symbol.for('fresh') === freshOnThread); globalThis.out = JSON.stringify(result);",
    );
    let out = it.run("out").unwrap();
    assert_eq!(
        it.to_str(&out).to_string(),
        r#"["it","out","in",3,true,true,true]"#
    );
}
