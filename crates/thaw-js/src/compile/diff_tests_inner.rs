//! Differential tests of compiled functions with inner closures (plan TJ157, PR B: function expressions and
//! arrows whose captured names are parameters, `var`s, block lexicals or `catch` parameters). Each program runs under `off` (the reference), `on`
//! and `check`; output and ok-ness must match, and the `on` run must compile the function under test, so a
//! program cannot pass by staying on the AST. Refused shapes stay on the AST and must say why.

use super::*;
use crate::Interp;

fn interp(src_units: &[&str], mode: CompileMode) -> Interp {
    let mut it = Interp::with_compile_mode(mode);
    it.compile_after = 1;
    for src in src_units {
        it.run_sloppy(src)
            .unwrap_or_else(|e| panic!("{mode:?}: {src}: {e:?}"));
    }
    it
}

/// Runs `units` (one realm, one unit after another) under all three modes, asserts identical output, and
/// asserts the `on` run compiled at least `min_compiled` functions. Returns the reference output.
fn same_units(units: &[&str], min_compiled: u64) -> Vec<String> {
    let want = interp(units, CompileMode::Off).out.clone();
    for mode in [CompileMode::On, CompileMode::Check] {
        let it = interp(units, mode);
        assert_eq!(it.out, want, "{mode:?}: {units:?}");
        if mode == CompileMode::On {
            assert!(
                it.cstats.compiled() >= min_compiled,
                "compiled {} < {min_compiled}: {units:?}",
                it.cstats.compiled()
            );
        }
    }
    want
}

fn same(src: &str, min_compiled: u64) -> Vec<String> {
    same_units(&[src], min_compiled)
}

fn strs(v: &[&str]) -> Vec<String> {
    v.iter().map(|s| s.to_string()).collect()
}

#[test]
fn counter_factory_matches_off() {
    // two independent counters; a closure outlives the call that made it
    let src = r#"
        function mk() { var n = 0; return function () { return ++n } }
        var a = mk(), b = mk();
        console.log("" + a() + "," + a() + "," + b() + "," + a() + "," + b());
    "#;
    assert_eq!(same(src, 1), strs(&["1,2,1,3,2"]));
    let it = interp(&[src], CompileMode::On);
    assert!(it.cstats.scope_frames() > 0, "no per-call scope was built");
    assert!(
        it.cstats.closures_created() > 0,
        "no compiled closure was created"
    );
    assert!(it.cstats.compiled_calls() > 0);
}

#[test]
fn shared_mutable_var_matches_off() {
    // two closures over one `var`; the outer reads it after calling one of them
    let src = r#"
        function pair() {
            var x = 1;
            var inc = function () { x = x + 1 };
            var get = function () { return x };
            inc(); inc();
            var seen = get();
            return seen + ":" + x;
        }
        console.log(pair());
        console.log(pair());
    "#;
    assert_eq!(same(src, 1), strs(&["3:3", "3:3"]));
}

#[test]
fn captured_names_reassigned_after_creation_matches_off() {
    // the closure reads a parameter and a `var` as they are when it runs, not when it was created
    let src = r#"
        function late(p) {
            var g = function () { return p + q };
            var q = 5;
            p = 10;
            q = q + 1;
            return g();
        }
        console.log(late(1));
    "#;
    assert_eq!(same(src, 1), strs(&["16"]));
}

#[test]
fn closure_over_param_and_curried_arrow_matches_off() {
    let src = r#"
        function adder(x) { return function (y) { return x + y } }
        var add5 = adder(5);
        console.log(add5(3));
        var curry = x => y => x + y;
        console.log(curry(2)(3));
    "#;
    assert_eq!(same(src, 1), strs(&["8", "5"]));
}

#[test]
fn inner_calls_and_loop_matches_off() {
    let src = r#"
        function sum(n) {
            var acc = 0;
            var add = function (i) { acc = acc + i };
            for (var i = 0; i < n; i++) add(i);
            return acc;
        }
        console.log(sum(5));
        function two() {
            var a = 1;
            var f = function () { return a * 2 };
            var g = function () { return f() + 1 };
            return g();
        }
        console.log(two());
    "#;
    assert_eq!(same(src, 1), strs(&["10", "3"]));
}

#[test]
fn callbacks_to_natives_match_off() {
    let src = r#"
        function scale(k) { return [1, 2, 3].map(function (x) { return x * k }) }
        console.log(scale(10).join(","));
        function sorted(p) { return [3, 1, 2].sort(function (a, b) { return (a - b) * p }) }
        console.log(sorted(1).join(","));
        function total() { var acc = 0; [1, 2, 3].forEach(function (x) { acc += x }); return acc }
        console.log(total());
        function red(k) { return [1, 2, 3].reduce(function (s, x) { return s + x * k }, 0) }
        console.log(red(2));
    "#;
    assert_eq!(same(src, 1), strs(&["10,20,30", "1,2,3", "6", "12"]));
}

#[test]
fn this_in_arrows_matches_off() {
    let src = r#"
        function F() { this.v = 1; return () => this.v }
        var g = F();
        console.log("" + g());
        var h = new F();
        console.log("" + h());
        var o = { v: 7, m: function () { return () => this.v } };
        console.log("" + o.m()());
        function S() { "use strict"; return () => this }
        console.log("" + (S()() === undefined));
        function W() { this.q = 4; return () => () => this.q }
        var w = W();
        console.log("" + w()());
    "#;
    same(src, 1);
}

#[test]
fn named_function_expression_matches_off() {
    // the self name is used by the outer body only (a slot), the closure does not name it
    let src = r#"
        var f = function nm(n) {
            var cb = function () { return 1 };
            return n ? nm(n - 1) + cb() : 0;
        };
        console.log("" + f(3));
    "#;
    assert_eq!(same(src, 1), strs(&["3"]));
}

#[test]
fn recursion_with_closures_matches_off() {
    // every call holds its own scope: each `g` returns its own call's `k`
    let src = r#"
        function rec(n) {
            var k = n;
            var g = function () { return k };
            if (n === 0) return g();
            return rec(n - 1) + g();
        }
        console.log("" + rec(3));
    "#;
    assert_eq!(same(src, 1), strs(&["6"]));
}

#[test]
fn duplicate_and_redeclared_params_match_off() {
    let src = r#"
        function dup(a, a) { var g = function () { return a }; return g() }
        console.log("" + dup(1, 2));
        function vp(p) { var p; var g = function () { return p }; return g() }
        console.log("" + vp(9));
    "#;
    assert_eq!(same(src, 1), strs(&["2", "9"]));
}

#[test]
fn scoped_name_operators_match_off() {
    // read before the `var`, typeof, `++`, `+=`, `||=`, and a write from the closure
    let src = r#"
        function ops() {
            var before = t;
            var t = 3;
            var c = function () { t = t + 1; return t };
            return [typeof t, before === undefined, t++, (t += 1), c(), (t ||= 9), t].join(",");
        }
        console.log(ops());
    "#;
    assert_eq!(same(src, 1), strs(&["number,true,3,5,6,6,6"]));
}

#[test]
fn cross_unit_closure_matches_off() {
    // the closure is created by a compiled function of an earlier unit (another run id)
    same_units(
        &[
            "function mk() { var n = 0; return function () { return ++n } }",
            "var c = mk(); console.log('' + c() + c());",
        ],
        1,
    );
}

#[test]
fn closure_creation_and_prototype_match_off() {
    let src = r#"
        function make() { return function () { return 1 } }
        var n = 0;
        for (var i = 0; i < 1000; i++) { var f = make(); if (f !== make()) n++; }
        console.log("" + n);
        function mkn() { var k = 1; return function (a, b) { return k } }
        var C = mkn();
        console.log("" + (typeof C.prototype) + C.length + (C.name === "") + (new C() instanceof C));
    "#;
    assert_eq!(same(src, 1), strs(&["1000", "object2truetrue"]));
}

#[test]
fn throw_from_callback_matches_off() {
    let src = r#"
        function boom(k) {
            var g = function () { if (k > 0) throw new Error("bad " + k); return 0 };
            return g();
        }
        function caller() { try { boom(2) } catch (e) { return e.message } return "none" }
        console.log(caller());
    "#;
    assert_eq!(same(src, 1), strs(&["bad 2"]));
}

// ----- negative controls -----

#[test]
fn closure_naming_only_globals_has_no_scope() {
    // the closure names no declared name: the outer compiles, and no per-call scope is built
    let src = r#"
        function g() { var q = function () { return Math.max(1, 2) }; return q() }
        console.log("" + g());
        console.log("" + g());
    "#;
    assert_eq!(same(src, 1), strs(&["2", "2"]));
    let it = interp(&[src], CompileMode::On);
    assert_eq!(it.cstats.scope_frames(), 0);
    assert!(it.cstats.compiled() >= 1);
}

/// A refused shape: it matches `off` and the outer function records `reason`. A function with a rejection
/// reason is never compiled; the inner function on its own may well compile, so `compiled()` is not asserted.
fn refused(src: &str, reason: FallbackReason) {
    same(src, 0);
    let it = interp(&[src], CompileMode::On);
    assert!(
        it.cstats.rejected(reason) >= 1,
        "no {reason:?} rejection for: {src}"
    );
}

/// `src` defines `f` (with no output of its own): `f` is run three times and must compile and agree with `off`.
fn block_case(f: &str, want: &str) {
    let src = format!("{f}\nfor (var r = 0; r < 3; r++) console.log('' + f());");
    assert_eq!(same(&src, 1), strs(&[want, want, want]), "{f}");
    let it = interp(&[&src], CompileMode::On);
    assert_eq!(it.cstats.rejected(FallbackReason::InnerFunction), 0, "{f}");
}

#[test]
fn captured_for_let_is_fresh_per_iteration() {
    block_case(
        "function f() { var fs = []; for (let i = 0; i < 3; i++) fs.push(() => i); return fs.map(g => g()) }",
        "0,1,2",
    );
    // the body's write lands in this iteration's binding, and the next one copies it before the update
    block_case(
        "function f() { var fs = []; for (let i = 0; i < 6; i++) { fs.push(() => i); i++ } return fs.map(g => g()) }",
        "1,3,5",
    );
    // a closure made in the initializer keeps the initial binding; `continue` still copies
    block_case(
        "function f() { var fs = [], first; for (let i = 0, g = () => i; i < 4; i++) { first = g; if (i === 1) continue; fs.push(() => i) } return [first(), ...fs.map(h => h())] }",
        "0,0,2,3",
    );
    // only one head name captured: the loop header is not fused over a stale slot
    block_case(
        "function f() { var out = []; for (let i = 0, o = []; i < 3; i++) { o.push(i); out.push(() => o.length) } return out.map(g => g()) }",
        "3,3,3",
    );
}

#[test]
fn captured_block_lexicals() {
    block_case(
        "function f() { var g; { let k = 1; g = function () { return k } } return g() }",
        "1",
    );
    block_case(
        "function f() { var fs = [], i = 0; while (i < 3) { const x = i++; fs.push(() => x) } return fs.map(g => g()) }",
        "0,1,2",
    );
    block_case(
        "function f() { var x = 'o', fs = []; if (true) { let x = 'i'; fs.push(() => x) } fs.push(() => x); return [...fs.map(g => g()), x] }",
        "i,o,o",
    );
    // the temporal dead zone of a captured block binding
    block_case(
        "function f() { var g; try { { g = () => k; g(); let k = 1 } } catch (err) { return err.name } }",
        "ReferenceError",
    );
    // a `const` stays read-only through the closure
    block_case(
        "function f() { try { { const k = 1; (() => { k = 2 })() } } catch (err) { return err.name } }",
        "TypeError",
    );
    // the scope is restored after `break`, a `throw` and a `finally`
    block_case(
        "function f() { var k = 'o', fs = []; for (;;) { let k = 'i'; fs.push(() => k); break } try { { let k = 't'; fs.push(() => k); throw 1 } } catch (e) { fs.push(() => k) } finally { let k = 'n'; fs.push(() => k) } return [k, ...fs.map(g => g())] }",
        "o,i,t,o,n",
    );
}

#[test]
fn captured_for_of_and_for_in_heads() {
    block_case(
        "function f() { var fs = []; for (const x of [1, 2]) fs.push(() => x); for (let k in { a: 1, b: 2 }) fs.push(() => k); return fs.map(g => g()) }",
        "1,2,a,b",
    );
    block_case(
        "function f() { var fs = []; for (const [a, b = () => a] of [[1], [2]]) fs.push(b); return fs.map(g => g()) }",
        "1,2",
    );
    // a user iterable, left early
    block_case(
        "function f() { var closed = 0, fs = []; var it = { [Symbol.iterator]() { return { n: 0, next() { return { value: this.n++, done: false } }, return() { closed++; return {} } } } }; for (const x of it) { fs.push(() => x); if (x === 2) break } return [closed, ...fs.map(g => g())] }",
        "1,0,1,2",
    );
    // the head's names are in their TDZ while the right-hand side runs
    block_case(
        "function f() { try { for (const x of [() => x].map(g => g())) return 'no' } catch (err) { return err.name } }",
        "ReferenceError",
    );
}

#[test]
fn captured_catch_bindings() {
    block_case(
        "function f() { try { throw 1 } catch (e) { return (function () { return e })() } }",
        "1",
    );
    block_case(
        "function f() { var x = 'o'; try { throw {} } catch ({ a = () => x }) { let x = 'body'; return [a(), (() => x)()] } }",
        "o,body",
    );
}

#[test]
fn inner_method_compiles() {
    let src = "function f() { var o = { m() { return 1 } }; return o.m() } console.log('' + f()); console.log('' + f());";
    same(src, 1);
    let it = interp(&[src], CompileMode::On);
    assert_eq!(it.cstats.rejected(FallbackReason::ObjectMethod), 0);
}

#[test]
fn inner_generator_compiles() {
    block_case(
        "function f() { var g = function* () { yield 1 }; var i = g(); var v = i.next().value; i.next(); return v }",
        "1",
    );
}

#[test]
fn inner_async_compiles() {
    block_case(
        "function f() { var n = 0, g = async function () { await null; n++ }, h = async () => { await g() }; h(); return typeof g + n }",
        "function0",
    );
}

#[test]
fn inner_async_and_generator_declarations_compile() {
    block_case(
        "function f() { var n = 1; async function a() { await null; n++ } function* g() { yield n } a(); return typeof a + g().next().value }",
        "function1",
    );
}

#[test]
fn refused_inner_class_stays_on_ast() {
    refused(
        "function f() { var C = class { m() { return 1 } }; return new C().m() } console.log('' + f());",
        FallbackReason::ClassBody,
    );
}

#[test]
fn inner_declaration_compiles() {
    let src = "function f() { function g() { return 1 } return g() } console.log('' + f()); console.log('' + f());";
    same(src, 1);
    let it = interp(&[src], CompileMode::On);
    assert_eq!(it.cstats.rejected(FallbackReason::InnerFunction), 0);
}
