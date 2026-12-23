//! Differential tests of the compiled free-name read cache (`Interp::read_free`): every way a cached binding can
//! move, disappear, be shadowed or be unreadable. Each program runs under `off` (reference), `on` and `check`;
//! the expected lines are Node's output.

use super::*;
use crate::Interp;

fn run_mode(units: &[&str], mode: CompileMode) -> (Vec<String>, Interp) {
    let mut it = Interp::with_compile_mode(mode);
    it.compile_after = 1;
    for src in units {
        it.run_sloppy(src)
            .unwrap_or_else(|e| panic!("{mode:?}: {src}: {e:?}"));
    }
    (it.out.clone(), it)
}

fn same_units(units: &[&str], want: &[&str]) {
    for mode in [CompileMode::Off, CompileMode::On, CompileMode::Check] {
        let (got, it) = run_mode(units, mode);
        assert_eq!(got, want, "{mode:?}: {units:?}");
        if mode == CompileMode::On {
            assert!(it.cstats.compiled() >= 1, "nothing compiled: {units:?}");
        }
    }
}

fn same(src: &str, want: &[&str]) {
    same_units(&[src], want)
}

#[test]
fn reassigned_module_bindings() {
    same(
        r#"
        let a = 1; var b = 1; const c = 1;
        function r() { return a + ',' + b + ',' + c }
        console.log(r()); console.log(r());
        a = 2; b = 'x'; console.log(r());
        "#,
        &["1,1,1", "1,1,1", "2,x,1"],
    );
}

#[test]
fn temporal_dead_zone_after_the_cache_is_filled() {
    // one function body over many scopes: a filled cache must not skip the next scope's dead zone
    same(
        r#"
        function mk(early) {
            var read = function () { return k };
            var out;
            if (early) { try { read() } catch (e) { out = e.name } }
            let k = 'v';
            return out || read() + read();
        }
        console.log(mk(false)); console.log(mk(true)); console.log(mk(false)); console.log(mk(true));
        "#,
        &["vv", "ReferenceError", "vv", "ReferenceError"],
    );
}

#[test]
fn one_function_over_different_scopes() {
    same(
        r#"
        var x = 'top';
        function mk(x) { return function () { return x } }
        var a = mk(1), b = mk(2);
        console.log([a(), b(), a(), b()].join());
        function deep(n) { var y = n; return (function () { return (function () { return y + x })() })() }
        console.log([deep(1), deep(2)].join());
        "#,
        &["1,2,1,2", "1top,2top"],
    );
}

#[test]
fn eval_adds_a_shadowing_binding_in_between() {
    same(
        r#"
        var x = 'global';
        function outer() {
            var read = function () { return x };
            var got = [read(), read()];
            eval("var x = 'local'");
            got.push(read());
            return got.join();
        }
        console.log(outer()); console.log(outer());
        "#,
        &["global,global,local", "global,global,local"],
    );
}

#[test]
fn global_object_writes_delete_and_accessors() {
    same(
        r#"
        function name(e) { return e.name }
        a = 'a'; b = 'b'; c = 'c';
        function r() { try { return c } catch (e) { return name(e) } }
        console.log(r()); console.log(r());
        delete globalThis.a; console.log(r());
        globalThis.c = 'c2'; console.log(r());
        delete globalThis.c; console.log(r());
        var n = 0;
        Object.defineProperty(globalThis, 'c', { get() { return 'get' + ++n }, configurable: true });
        console.log(r()); console.log(r());
        "#,
        &["c", "c", "c", "c2", "ReferenceError", "get1", "get2"],
    );
}

#[test]
fn builtin_replaced() {
    same(
        r#"
        function r() { return parseInt('7') }
        console.log('' + r()); console.log('' + r());
        globalThis.parseInt = function () { return 'mine' }; console.log('' + r());
        "#,
        &["7", "7", "mine"],
    );
}

#[test]
fn later_script_shadows_a_global_property_lexically() {
    same_units(
        &[
            "globalThis.X = 'property'; function r() { return X } console.log(r()); console.log(r());",
            "let X = 'lexical'; console.log(r()); X = 'again'; console.log(r()); console.log(globalThis.X);",
        ],
        &["property", "property", "lexical", "again", "property"],
    );
}

#[test]
fn functions_of_another_realm_read_their_own_globals() {
    let vm = include_str!("../../../thaw-registry/src/registry/builtins/system/vm_context.js");
    let src = r#"
        var n = 'host';
        var box = { n: 'guest' };
        var guest = runInNewContext('(function () { return n })', box);
        function host() { return n }
        console.log([host(), guest(), host(), guest()].join());
        box.n = 'changed'; n = 'host2';
        console.log([host(), guest()].join());
    "#;
    same_units(&[vm, src], &["host,guest,host,guest", "host2,changed"]);
}
