//! A builtin run drops the cached definitions no closure holds when it ends (`evict_unheld_defs`): the AST copy
//! an IIFE-wrapped prelude's definition holds is freed, and a definition needed again is rebuilt.
use super::*;

fn out(it: &mut Interp, src: &str) -> String {
    let v = it
        .run(src)
        .unwrap_or_else(|_| panic!("script must run: {src}"));
    it.to_str(&v).to_string()
}

#[test]
fn no_large_unheld_prelude_definition_survives_build() {
    let it = Interp::new();
    let big = it
        .fn_cache
        .iter()
        .filter(|((run, _), d)| it.builtin_runs.contains(run) && Rc::strong_count(d) == 1)
        .map(|(_, d)| d.src.2 - d.src.1)
        .max()
        .unwrap_or(0);
    // the IIFE wrappers of the preludes span 16 KB to 175 KB of source
    assert!(
        big < 10_000,
        "an unheld prelude definition of {big} bytes was kept"
    );
}

#[test]
fn an_evicted_definition_is_rebuilt_and_behaves_the_same() {
    let mut it = Interp::new();
    it.run_builtin(
        "globalThis.zzMk = function () { return function zzInner(a, b) { return a + b; }; };
         globalThis.zzFirst = zzMk();
         zzMk();
         globalThis.zzWrapped = (function () { return function zzSecond(x) { return x * 2; }; })();",
    )
    .unwrap_or_else(|_| panic!("builtin run must work"));
    // the definition of the discarded `zzMk()` result had no holder when the run ended; the wrapper IIFE's neither
    let held = |it: &Interp, name: &str| {
        it.fn_cache
            .values()
            .filter(|d| d.name.as_deref() == Some(name))
            .count()
    };
    // `zzFirst` still holds its definition (same text, same cache entry as the discarded call's)
    assert_eq!(held(&it, "zzInner"), 1);
    let before = out(
        &mut it,
        "[zzFirst.name, zzFirst.length, zzFirst(2, 3), zzFirst.toString()].join('|')",
    );
    // a closure made after the run, from the same function expression
    let after = out(
        &mut it,
        "var zzAgain = zzMk(); [zzAgain.name, zzAgain.length, zzAgain(2, 3), zzAgain.toString()].join('|')",
    );
    assert_eq!(before, after);
    assert_eq!(out(&mut it, "zzWrapped.name + zzWrapped(21)"), "zzSecond42");
    assert_eq!(out(&mut it, "String(zzAgain !== zzFirst)"), "true");
}

#[test]
fn an_unheld_definition_is_dropped_and_a_later_closure_rebuilds_it() {
    let mut it = Interp::new();
    it.run_builtin(
        "globalThis.zzMk2 = function () { return function zzGone(a) { return a + 1; }; }; zzMk2(); void 0;",
    )
    .unwrap_or_else(|_| panic!("builtin run must work"));
    let cached = |it: &Interp| {
        it.fn_cache
            .values()
            .any(|d| d.name.as_deref() == Some("zzGone"))
    };
    assert!(
        !cached(&it),
        "the unheld definition must be evicted at the end of the run"
    );
    assert_eq!(
        out(&mut it, "var zzG = zzMk2(); zzG.name + zzG(1)"),
        "zzGone2"
    );
    assert!(cached(&it), "calling again rebuilds the definition");
    // a user script's definitions are never touched by the builtin eviction
    assert!(it.run("function zzUser() {} zzUser();").is_ok());
    assert!(it
        .fn_cache
        .values()
        .any(|d| d.name.as_deref() == Some("zzUser")));
}

#[test]
fn the_idle_cache_is_small() {
    let it = Interp::new();
    let dead = it
        .fn_cache
        .values()
        .filter(|d| Rc::strong_count(d) == 1)
        .count();
    // measured: about 55 of 1780 definitions have no holder after the build (the wrappers are gone)
    assert!(dead < 400, "{dead} unheld definitions");
}
