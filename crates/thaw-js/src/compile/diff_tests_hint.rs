//! Differential tests of the per-site property position hints (`propic.rs`): a hint is only a guess, so every
//! shape of object a site can see must read and write exactly what the uncompiled interpreter does.

use super::*;
use crate::Interp;

fn run_mode(src: &str, mode: CompileMode) -> (Vec<String>, bool) {
    let mut it = Interp::with_compile_mode(mode);
    it.compile_after = 1;
    let ok = it.run_sloppy(src).is_ok();
    (it.out.clone(), ok)
}

fn same(src: &str) -> Vec<String> {
    let (want, ok_want) = run_mode(src, CompileMode::Off);
    for mode in [CompileMode::On, CompileMode::Check] {
        let (got, ok) = run_mode(src, mode);
        assert_eq!(ok, ok_want, "{mode:?}: {src}");
        assert_eq!(got, want, "{mode:?}: {src}");
    }
    want
}

#[test]
fn one_site_many_layouts() {
    let out = same(
        r#"
        function rd(o) { return o.x; }
        function wr(o, v) { o.x = v; return o.x; }
        var a = { x: 1 }, b = { y: 0, x: 2 }, c = { y: 0, z: 0, x: 3 };
        var d = Object.create({ x: 4 }), e = {}, f = Object.freeze({ x: 5 });
        var g = { get x() { return 6; } }, arr = [1], fn = function () {};
        fn.x = 7;
        var all = [a, b, c, d, e, f, g, arr, fn, a, b, c];
        for (var r = 0; r < 3; r++) console.log(all.map(rd).join());
        for (var r = 0; r < 3; r++) console.log(all.map(function (o) { return wr(o, 9); }).join());
        console.log(rd(a), rd(b), rd(c), rd(d), rd(e), rd(f), rd(g), rd(fn), Object.keys(d).join());
        "#,
    );
    assert_eq!(out.len(), 7);
}

#[test]
fn delete_and_redefine_between_reads() {
    same(
        r#"
        function rd(o) { return o.k; }
        var o = { a: 1, k: 2, b: 3 };
        console.log(rd(o), rd(o));
        delete o.a; console.log(rd(o));
        delete o.k; console.log(rd(o));
        o.k = 7; console.log(rd(o), Object.keys(o).join());
        Object.defineProperty(o, 'k', { get() { return 'g'; }, configurable: true });
        console.log(rd(o));
        Object.defineProperty(o, 'k', { value: 1, writable: false });
        o.k = 5; console.log(rd(o));
        "#,
    );
}

#[test]
fn method_through_prototype_chain() {
    same(
        r#"
        class A { m() { return 'A'; } }
        class B extends A { n() { return 'B'; } }
        class C extends B { m() { return 'C' + super.m(); } }
        function call(o) { return o.m(); }
        var xs = [new A(), new B(), new C(), new A(), new C()];
        for (var i = 0; i < 3; i++) console.log(xs.map(call).join());
        A.prototype.m = function () { return 'patched'; };
        console.log(xs.map(call).join());
        var p = new Proxy({}, { get(t, k) { return () => 'px'; } });
        console.log(call(p), call(xs[0]), call(Object.create(p)));
        "#,
    );
}

#[test]
fn write_hint_respects_setters_and_readonly() {
    same(
        r#"
        'use strict';
        function wr(o) { o.x = 1; return o.x; }
        var log = [];
        var s = { set x(v) { log.push(v); }, get x() { return 'sx'; } };
        var ro = Object.defineProperty({}, 'x', { value: 0, writable: false });
        var inh = Object.create({ set x(v) { log.push('inh' + v); } });
        console.log(wr({ x: 0 }), wr({ y: 0, x: 0 }), wr(s), wr(inh), wr({}));
        try { wr(ro); } catch (e) { console.log(e.constructor.name); }
        try { wr(Object.freeze({ x: 0 })); } catch (e) { console.log(e.constructor.name); }
        console.log(log.join());
        "#,
    );
}

#[test]
fn adding_properties_respects_the_chain() {
    same(
        r#"
        function add(o) { o.k = 1; return o.k; }
        var seen = [];
        var withSetter = Object.create({ set k(v) { seen.push('set' + v); } });
        var withRo = Object.create(Object.defineProperty({}, 'k', { value: 'ro', writable: false }));
        var withProxy = Object.create(new Proxy({}, { set(t, k, v, r) { seen.push('px' + v); return true; } }));
        var noext = Object.preventExtensions({});
        var sealed = Object.seal({});
        console.log(add({}), add(Object.create(null)), add(Object.create({ k: 0 })), add(new (class { })()));
        console.log(add(withSetter), add(withRo), add(withProxy), seen.join());
        console.log(add(noext), add(sealed), Object.keys(noext).length, Object.keys(sealed).length);
        function Pt(x, y) { this.x = x; this.y = y; }
        var ps = [new Pt(1, 2), new Pt(3, 4)];
        Pt.prototype.z = 9;
        console.log(JSON.stringify(ps), Object.keys(ps[0]).join(), ps[1].z);
        var big = {}; for (var i = 0; i < 20; i++) big['p' + i] = i;
        console.log(add(big), Object.keys(big).length);
        var arr = [1, 2]; arr.k = 3; console.log(add(arr), arr.length, Object.keys(arr).join());
        var fn = function () {}; console.log(add(fn), Object.keys(fn).join());
        "#,
    );
}

#[test]
fn length_reads() {
    same(
        r#"
        function len(o) { return o.length; }
        var xs = [[1, 2, 3], 'héllo', { length: 7 }, [], new Array(5), function (a, b) {}, 'x'.repeat(3), new String('ab')];
        for (var i = 0; i < 3; i++) console.log(xs.map(len).join());
        var s = [1]; s[100] = 1; console.log(len(s));
        "#,
    );
}

#[test]
fn primitive_receivers() {
    same(
        r#"
        function m(v) { return v.toString; }
        function call(v) { return v.toFixed ? v.toFixed(1) : v.charAt(0); }
        var vs = ['ab', 3, 'cd', 4.25, true, 1n, Symbol.iterator.description];
        for (var i = 0; i < 2; i++) console.log(vs.map(function (v) { return typeof m(v); }).join());
        console.log(call('xyz'), call(2), call('q'), call(1.5));
        String.prototype.shout = function () { return this.toUpperCase() + '!'; };
        Number.prototype.twice = function () { return this * 2; };
        function sh(v) { return v.shout ? v.shout() : v.twice(); }
        console.log(sh('a'), sh(4), sh('b'));
        Object.defineProperty(String.prototype, 'acc', { get() { return typeof this; }, configurable: true });
        function acc(v) { return v.acc; }
        console.log(acc('s'), acc('t'));
        "#,
    );
}

#[test]
fn private_members_compile_and_match() {
    let out = same(
        r#"
        class Counter {
          #n = 0; static #made = 0; #log = [];
          constructor(start) { this.#n = start; Counter.#made++; }
          inc(by) { this.#n += by; this.#log.push(this.#n); return this.#n; }
          bump() { return ++this.#n + this.#n++; }
          get #double() { return this.#n * 2; }
          set #double(v) { this.#n = v / 2; }
          #helper(x) { return x + this.#n; }
          run(x) { this.#double = x * 2; return this.#double + this.#helper(1); }
          peek(o) { return o?.#n; }
          static made() { return Counter.#made; }
          static has(o) { return #n in o; }
          history() { return this.#log.join(); }
        }
        var c = new Counter(5);
        for (var i = 0; i < 3; i++) console.log(c.inc(i), c.bump(), c.run(i));
        console.log(c.peek(c), c.peek(null), Counter.made(), Counter.has(c), Counter.has({}), c.history());
        try { c.peek({}); } catch (e) { console.log(e.constructor.name); }
        try { Counter.prototype.inc.call({}, 1); } catch (e) { console.log(e.constructor.name); }
        "#,
    );
    assert!(out.len() >= 5);
}

#[test]
fn private_keys_differ_per_class_evaluation() {
    same(
        r#"
        function make() { return class { #v = 1; static get(o) { return o.#v; } set(o) { o.#v = 2; return o.#v; } }; }
        var A = make(), B = make();
        var a = new A(), b = new B();
        for (var i = 0; i < 3; i++) console.log(A.get(a), B.get(b));
        try { A.get(b); } catch (e) { console.log(e.constructor.name); }
        try { new B().set(a); } catch (e) { console.log(e.constructor.name); }
        "#,
    );
}
