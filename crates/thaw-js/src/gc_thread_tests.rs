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
