use super::*;

/// Run `src` and return the console.log lines (or the uncaught error text).
fn run(src: &str) -> Vec<String> {
    let mut it = Interp::new();
    match it.run(src) {
        Ok(_) => std::mem::take(&mut it.out),
        Err(Ctl::Throw(v)) => {
            let mut out = it.out.clone();
            out.push(format!("Uncaught {}", it.to_str(&v)));
            out
        }
        Err(Ctl::Unsupported(f)) => vec![format!("unsupported: {f}")],
        Err(_) => vec!["stray completion".into()],
    }
}

fn one(src: &str) -> String {
    run(src).join("|")
}

/// Run `src` as the main file (`run_main`, which `thaw-js-node` and `node -e` use).
fn run_main_lines(src: &str) -> String {
    let mut it = Interp::new();
    match it.run_main(src) {
        Ok(_) => it.out.join("|"),
        Err(Ctl::Unsupported(f)) => format!("unsupported: {f}"),
        Err(_) => "error".into(),
    }
}

// Node 22 runs a plain .js main file as a sloppy CommonJS script, so these are valid there.
#[test]
fn main_plain_script_is_sloppy_like_node() {
    assert_eq!(
        run_main_lines("var o = {a: 1}; with (o) { console.log(a) }"),
        "1"
    );
    assert_eq!(
        run_main_lines("function eval() {} console.log(typeof eval)"),
        "function"
    );
    assert_eq!(
        run_main_lines("var arguments = 1; console.log(arguments)"),
        "1"
    );
    assert_eq!(
        run_main_lines("console.log(1)\n<!-- html comment\nconsole.log(2)\n"),
        "1|2"
    );
}

// Node runs a CommonJS module sloppy too: `run_commonjs` parses its text as a script first, like `run_main`.
#[test]
fn commonjs_source_is_sloppy_like_node() {
    let num = |src: &str| {
        Interp::new()
            .run_commonjs(src)
            .expect("commonjs source runs")
            .as_number()
    };
    assert_eq!(
        num("var o = {a: 1}; with (o) { module.exports = a + 1 }"),
        Some(2.0)
    );
    assert_eq!(
        num("function eval() {} module.exports = typeof eval === 'function' ? 1 : 0"),
        Some(1.0)
    );
    assert_eq!(
        num("var arguments = 5; module.exports = arguments"),
        Some(5.0)
    );
    assert_eq!(num("module.exports = 010"), Some(8.0));
    assert_eq!(
        num("'use strict'; try { undeclaredVar = 1; module.exports = 0 } catch (e) { module.exports = e.name === 'ReferenceError' ? 1 : 2 }"),
        Some(1.0)
    );
}

// Module syntax keeps the module goal: the entry is handed to the ESM path, not run as a script.
#[test]
fn main_module_syntax_keeps_the_module_goal() {
    assert_eq!(
        run_main_lines("export const x = 4; console.log(x)"),
        "unsupported: esm-syntax"
    );
}

#[test]
fn arithmetic_strings_and_coercion() {
    assert_eq!(
        one("console.log(1 + 2 * 3, 7 % 4, 2 ** 10, 1 / 4, 0.1 + 0.2)"),
        "7 3 1024 0.25 0.30000000000000004"
    );
    assert_eq!(
        one("console.log('a' + 1, 1 + '2', '3' * '4', true + 1, null + 1, undefined + 1)"),
        "a1 12 12 2 1 NaN"
    );
    assert_eq!(
        one("console.log(5 / 0, -5 / 0, 0 / 0, -0, 1e21, 123456789012)"),
        "Infinity -Infinity NaN -0 1e+21 123456789012"
    );
    assert_eq!(
        one("console.log(5 >> 1, -5 >>> 28, 1 << 31, 6 & 3, 6 | 3, 6 ^ 3, ~5)"),
        "2 15 -2147483648 2 7 5 -6"
    );
    assert_eq!(one("console.log(`x${1 + 1}y${'z'}`)"), "x2yz");
}

#[test]
fn number_formatting_matches_js() {
    assert_eq!(one("console.log(1e21, 1e-7, 1.5e-7, 123e20, 0.000001, 1.5e300, -1e21, String(-0), 100, 1.5)"), "1e+21 1e-7 1.5e-7 1.23e+22 0.000001 1.5e+300 -1e+21 0 100 1.5");
}

#[test]
fn equality_and_typeof() {
    assert_eq!(one("console.log(1 == '1', 1 === '1', null == undefined, null === undefined, NaN == NaN, 'a' < 'b')"), "true false true false false true");
    assert_eq!(one("console.log(typeof 1, typeof 'a', typeof undefined, typeof null, typeof {}, typeof function(){}, typeof nope)"), "number string undefined object object function undefined");
}

#[test]
fn closures_and_per_iteration_bindings() {
    assert_eq!(one("function mk(){ var n = 0; return function(){ return ++n; }; } var c = mk(); c(); c(); console.log(c(), mk()())"), "3 1");
    assert_eq!(one("var fs = []; for (let i = 0; i < 3; i++) fs.push(() => i); console.log(fs[0](), fs[1](), fs[2]())"), "0 1 2");
    assert_eq!(one("var fs = []; for (var i = 0; i < 3; i++) fs.push(() => i); console.log(fs[0](), fs[2]())"), "3 3");
}

#[test]
fn interned_declared_names_are_bounded_by_distinct_names() {
    // 10k distinct `let` names, each in its own block, inside a loop that runs twice
    let mut src = String::from("for (let r = 0; r < 2; r++) {\n");
    for i in 0..10_000 {
        src.push_str(&format!("{{ let v{i} = {i}; }}\n"));
    }
    src.push_str("}\n");
    let mut it = Interp::new();
    let before = it.names.len();
    assert!(it.run(&src).is_ok(), "first run");
    let after_one = it.names.len();
    assert_eq!(after_one - before, 10_001, "10k block names plus `r`");
    assert!(it.run(&src).is_ok(), "second run");
    assert_eq!(
        it.names.len(),
        after_one,
        "re-executing declarations interns nothing new"
    );
}

#[test]
fn shadowing_and_closures_resolve_with_interned_names() {
    assert_eq!(
        one(
            "let x = 1; function f(){ return x } { let x = 2; console.log(f(), x) } console.log(x)"
        ),
        "1 2|1"
    );
    assert_eq!(one("var fs = []; for (let i = 0; i < 3; i++) { let j = i * 2; fs.push(() => i + j) } console.log(fs[0](), fs[1](), fs[2]())"), "0 3 6");
    assert_eq!(one("let e = 'outer'; try { throw 'inner' } catch (e) { let e2 = e; console.log(e, e2) } console.log(e)"), "inner inner|outer");
    assert_eq!(one("function mk(){ let n = 0; class C { static k = n } let g = () => n; n = 5; return [g(), C.k] } console.log(mk().join(','))"), "5,0");
}

#[test]
fn recursion_hoisting_and_default_rest_params() {
    assert_eq!(
        one("console.log(fib(15)); function fib(n){ return n < 2 ? n : fib(n-1) + fib(n-2); }"),
        "610"
    );
    assert_eq!(one("function f(a, b = 10, ...r){ return a + b + r.length; } console.log(f(1), f(1, 2), f(1, 2, 3, 4))"), "11 3 5");
    assert_eq!(
        one("console.log(h()); var h = function(){ return 1; }"),
        "Uncaught TypeError: h is not a function"
    );
    assert_eq!(
        one("var x = 1; { var x = 2; } console.log(x); let y = 1; { let y = 2; } console.log(y)"),
        "2|1"
    );
}

#[test]
fn objects_arrays_prototypes_and_new() {
    assert_eq!(one("var o = {a: 1, 'b c': [1, 2], f(){ return this.a; }}; console.log(o.a, o['b c'].length, o.f()); o.z = 5; delete o.a; console.log(Object.keys(o).join())"), "1 2 1|b c,f,z");
    assert_eq!(one("function P(n){ this.n = n; } P.prototype.get = function(){ return this.n; }; var p = new P(7); console.log(p.get(), p instanceof P, p.constructor === P, 'get' in p)"), "7 true true true");
    assert_eq!(one("var a = [3, 1, 2]; a.push(4); a[6] = 9; console.log(a.length, a.join('-'), a.indexOf(2), [1,2,3].slice(1).join(), [1].concat([2],[3,4]).length)"), "7 3-1-2-4---9 2 2,3 4");
    assert_eq!(one("console.log([1,2,3].map(x => x * 2).filter(x => x > 2).reduce((s, x) => s + x, 0), [1,2,3].reduce((s, x) => s + x))"), "10 6");
    assert_eq!(one("var x = {a: 1, b: {c: [1, 'two']}}; console.log(x); console.log([], {}, 'top', ['in'])"), "{ a: 1, b: { c: [ 1, 'two' ] } }|[] {} top [ 'in' ]");
    assert_eq!(one("var o = Object.create({inherited: 1}); o.own = 2; console.log(o.inherited, o.own, Object.keys(o).join())"), "1 2 own");
}

#[test]
fn control_flow_labels_switch_and_loops() {
    assert_eq!(one("var s = 0; outer: for (var i = 0; i < 5; i++) { for (var j = 0; j < 5; j++) { if (j == 2) continue outer; if (i == 3) break outer; s += 1; } } console.log(s, i)"), "6 3");
    assert_eq!(one("function f(x){ switch (x) { case 1: return 'one'; case 2: case 3: return 'few'; default: return 'many'; } } console.log(f(1), f(3), f(9))"), "one few many");
    assert_eq!(one("var i = 0, s = ''; do { s += i; i++; } while (i < 3); while (true) { if (++i > 5) break; } for (var k in {p: 1, q: 2}) s += k; for (var ch of 'xy') s += ch; console.log(s, i)"), "012pqxy 6");
}

#[test]
fn exceptions_and_runtime_errors() {
    assert_eq!(one("try { throw new Error('boom'); } catch (e) { console.log(e.message, e instanceof Error, String(e)); } finally { console.log('fin'); }"), "boom true Error: boom|fin");
    assert_eq!(
        one("try { null.x } catch (e) { console.log(e.name + ': ' + e.message) }"),
        "TypeError: Cannot read properties of null (reading 'x')"
    );
    assert_eq!(
        one("try { nope } catch (e) { console.log(e instanceof ReferenceError, e.message) }"),
        "true nope is not defined"
    );
    assert_eq!(
        one("const c = 1; try { c = 2 } catch (e) { console.log(e.message) }"),
        "Assignment to constant variable."
    );
    assert_eq!(
        one("function f(){ try { return 1 } finally { console.log('cleanup') } } console.log(f())"),
        "cleanup|1"
    );
    assert_eq!(one("throw new TypeError('t')"), "Uncaught TypeError: t");
}

#[test]
fn stack_overflow_is_a_range_error_not_a_crash() {
    let src = "function r(n){ return r(n + 1); } try { r(0) } catch (e) { console.log(e instanceof RangeError, e.message) }";
    // deep native recursion needs a big stack in debug test threads
    let out = std::thread::Builder::new()
        .stack_size(64 << 20)
        .spawn(move || one(src))
        .unwrap()
        .join()
        .unwrap();
    assert_eq!(out, "true Maximum call stack size exceeded");
}

#[test]
fn strings_and_math_builtins() {
    assert_eq!(one("var s = 'Hello, World'; console.log(s.length, s.charAt(1), s.charCodeAt(0), s.indexOf('World'), s.slice(-5), s.toUpperCase(), s.split(', ').length, s[0])"), "12 e 72 7 World HELLO, WORLD 2 H");
    assert_eq!(one("console.log(Math.floor(2.7), Math.max(1, 5, 3), Math.min(), Math.round(2.5), Math.pow(2, 8), parseInt('42px'), parseInt('ff', 16), isNaN('x'), Number('  12 '))"), "2 5 Infinity 3 256 42 255 true 12");
}

#[test]
fn unsupported_constructs_name_the_feature() {
    // generators, BigInt, `new.target` and private names are implemented (tests/differential/lang)
    assert_eq!(one("var m = import.meta"), "unsupported: import.meta");
    assert_eq!(one("var r = import('x')"), "unsupported: import()");
    assert_eq!(one("import x from 'y'"), "unsupported: esm-syntax");
}

/// Evaluates `src` as a global-script expression and returns its value. `eval_function` parses
/// script goal, which rejects `import.meta`, so these tests go through `run`.
fn esm_expr(it: &mut Interp, src: &str) -> Value {
    it.run(&format!("var __esm_fn = {src};")).expect("runs");
    let get = it
        .eval_function("(function () { return __esm_fn; })")
        .expect("compiles");
    it.call(&get, &Value::Undefined, &[]).expect("getter")
}

#[test]
fn esm_import_meta_and_import_read_in_scope_hooks() {
    let mut it = Interp::new();
    let meta = esm_expr(&mut it, "{ url: 'file:///a.mjs' }");
    let import = esm_expr(&mut it, "function (s) { return Promise.resolve(s); }");
    let f = esm_expr(
        &mut it,
        "function(__thaw_esm_meta, __thaw_esm_import){ return [import.meta.url, typeof import('x').then] }",
    );
    let v = it
        .call(&f, &Value::Undefined, &[meta, import])
        .expect("runs");
    assert_eq!(it.to_str(&v).to_string(), "file:///a.mjs,function");
}

#[test]
fn esm_hooks_absent_keep_the_unsupported_error() {
    let mut it = Interp::new();
    let meta = esm_expr(&mut it, "function () { return import.meta.url; }");
    match it.call(&meta, &Value::Undefined, &[]) {
        Err(Ctl::Unsupported(f)) => assert_eq!(f, "import.meta"),
        other => panic!("{:?}", other.err()),
    }
    let dynamic = esm_expr(&mut it, "function () { return import('x'); }");
    match it.call(&dynamic, &Value::Undefined, &[]) {
        Err(Ctl::Unsupported(f)) => assert_eq!(f, "import()"),
        other => panic!("{:?}", other.err()),
    }
}

#[test]
fn esm_import_meta_is_visible_from_nested_functions() {
    let mut it = Interp::new();
    let meta = esm_expr(&mut it, "{ url: 'file:///n.mjs' }");
    let f = esm_expr(
        &mut it,
        "function(__thaw_esm_meta){ return (() => (function () { return import.meta.url; })())(); }",
    );
    let v = it.call(&f, &Value::Undefined, &[meta]).expect("runs");
    assert_eq!(it.to_str(&v).to_string(), "file:///n.mjs");
}

#[test]
fn esm_import_passes_the_specifier_through_unchanged() {
    let mut it = Interp::new();
    let hook = esm_expr(&mut it, "function (s) { return s; }");
    let f = esm_expr(
        &mut it,
        "function(__thaw_esm_import){ var o = {}; var n = 0; var r = import(n++); return [r, n, import(o) === o].join() }",
    );
    let v = it.call(&f, &Value::Undefined, &[hook]).expect("runs");
    assert_eq!(it.to_str(&v).to_string(), "0,1,true");
}

#[test]
fn destructuring_spread_and_accessors() {
    assert_eq!(one("var {a, b: [c, d = 4], ...r} = {a: 1, b: [2], x: 5, y: 6}; console.log(a, c, d, Object.keys(r).join())"), "1 2 4 x,y");
    assert_eq!(
        one("var [x, , y = 9, ...z] = [1, 2, undefined, 4, 5]; console.log(x, y, z.join())"),
        "1 9 4,5"
    );
    assert_eq!(
        one("function f({a, b = 2}, [c]) { return a + b + c } console.log(f({a: 1}, [3]))"),
        "6"
    );
    assert_eq!(
        one("var a = 1, b = 2; [a, b] = [b, a]; console.log(a, b)"),
        "2 1"
    );
    assert_eq!(one("var o = {get v(){ return this._v * 2 }, set v(x){ this._v = x }, _v: 1}; o.v = 21; console.log(o.v, Object.keys(o).join())"), "42 v,_v");
    assert_eq!(one("var base = {a: 1}; var o = {...base, b: 2, ...{c: 3}}; console.log(JSON.stringify(o)); console.log(Math.max(...[1, 5, 3]))"), "{\"a\":1,\"b\":2,\"c\":3}|5");
    assert_eq!(one("function f(){ return arguments.length + ':' + Array.prototype.slice.call(arguments, 1).join() } console.log(f(1, 2, 3))"), "3:2,3");
    assert_eq!(one("var o = {}; Object.defineProperty(o, 'h', {value: 1}); o.e = 2; console.log(Object.keys(o).join(), o.h, JSON.stringify(o))"), "e 1 {\"e\":2}");
}

#[test]
fn classes_inheritance_and_super() {
    let src = "class A { constructor(n) { this.n = n } get dbl() { return this.n * 2 } static make(n) { return new this(n) } hi() { return 'A' + this.n } }
               class B extends A { f = 10; constructor(n) { super(n + 1); this.g = this.f + this.n } hi() { return 'B' + super.hi() } }
               var b = B.make(1); console.log(b.hi(), b.dbl, b.g, b instanceof A, b instanceof B, typeof A, Object.keys(b).join());
               try { A(1) } catch (e) { console.log(e.message) }";
    assert_eq!(
        one(src),
        "BA2 4 12 true true function n,f,g|Class constructor A cannot be invoked without 'new'"
    );
    assert_eq!(one("class E extends Error { constructor(m) { super(m); this.name = 'E' } } try { throw new E('bad') } catch (e) { console.log(e instanceof E, e instanceof Error, String(e)) }"), "true true E: bad");
    assert_eq!(one("class S { static count = 0; static inc() { return ++S.count } } S.inc(); console.log(S.inc())"), "2");
}

#[test]
fn map_set_symbol_and_optional_chaining() {
    assert_eq!(one("var m = new Map([['a', 1]]); m.set('b', 2).set('a', 3); var s = []; m.forEach((v, k) => s.push(k + v)); console.log(m.size, m.get('a'), m.has('z'), s.join(), [...m.keys()].join(), m.keys().next().value)"), "2 3 false a3,b2 a,b a");
    assert_eq!(one("var s = new Set([1, 2, 2, 3]); s.add(4).delete(1); var t = 0; for (var v of s) t += v; console.log(s.size, t, s.has(2), [...s].join())"), "3 9 true 2,3,4");
    assert_eq!(one("var a = Symbol('x'), b = Symbol('x'); var o = {}; o[a] = 1; o[b] = 2; console.log(typeof a, a === b, o[a], o[b], Object.keys(o).length, Symbol.for('k') === Symbol.for('k'))"), "symbol false 1 2 0 true");
    assert_eq!(one("var o = {a: {b: null, f() { return 7 }}}; console.log(o?.a?.b?.c, o.a?.f?.(), o.x?.y.z, o.a.g?.(), o?.['a']?.b)"), "undefined 7 undefined undefined null");
}

#[test]
fn regexp_and_string_methods() {
    assert_eq!(one("var m = /(\\d+)-(?<w>[a-z]+)/i.exec('x 12-Ab y'); console.log(m[0], m[1], m.index, m.groups.w, m.length)"), "12-Ab 12 2 Ab 3");
    assert_eq!(one("var r = /a(b)?/g; var out = []; var m; while ((m = r.exec('ab a ab')) !== null) out.push(m[0] + '@' + m.index + ':' + r.lastIndex); console.log(out.join())"), "ab@0:2,a@3:4,ab@5:7");
    assert_eq!(one("console.log('a-b_c d'.replace(/[-_ ]/g, '.'), 'abc'.replace(/(b)/, '[$1$&]'), 'x1y22'.replace(/\\d+/g, d => d * 2), 'aaa'.replace('a', 'b'), 'aaa'.replaceAll('a', 'b'))"), "a.b.c.d a[bb]c x2y44 baa bbb");
    assert_eq!(one("console.log('a1b22c'.split(/\\d+/).join('|'), 'abc'.split('').length, 'a,b,,c'.split(',').length, 'a1b'.split(/(\\d)/).join('|'), 'ab'.split(/(?:)/).join('|'))"), "a|b|c 3 4 a|1|b a|b");
    assert_eq!(one("console.log('foo bar'.match(/o+/)[0], 'a1b2'.match(/\\d/g).join(), 'abc'.match(/z/), 'abc'.search(/c/), /^a.c$/.test('abc'), /^a.c$/.test('abcd'), new RegExp('x+', 'g').flags, String(/a\\/b/gi))"), "oo 1,2 null 2 true false g /a\\/b/gi");
}

#[test]
fn string_replace_uses_utf16_units_with_astral() {
    // match indices and $` $' offsets are UTF-16 units; an astral char before/inside/after shifts nothing
    assert_eq!(
        one("console.log('x😀y1'.replace(/\\d/, '[$&]'))"),
        "x😀y[1]"
    );
    assert_eq!(one("console.log('a😀b'.replace(/😀/, '<$&>'))"), "a<😀>b");
    assert_eq!(
        one("console.log('1😀'.replace(/1/, \"[$'$&]\"))"),
        "[😀1]😀"
    );
    assert_eq!(
        one("console.log('😀1😀2'.replace(/\\d/g, '<$&>'))"),
        "😀<1>😀<2>"
    );
    assert_eq!(one("console.log('😀a'.replace(/a/, '[$`]'))"), "😀[😀]");
    assert_eq!(
        one("console.log('😀a1'.replace(/(?<d>\\d)/, '[$<d>]'))"),
        "😀a[1]"
    );
    // function replacer receives the UTF-16 offset (and the subject)
    assert_eq!(one("console.log('😀a'.replace(/a/, (m, o) => o))"), "😀2");
    assert_eq!(
        one("console.log('😀ab'.replace(/b/g, (m, o, s) => '' + o + s.length))"),
        "😀a34"
    );
    // string pattern (replace and replaceAll) and global regexp with $`
    assert_eq!(
        one("console.log('😀a😀a'.replaceAll('a', \"[$`]\"))"),
        "😀[😀]😀[😀a😀]"
    );
    assert_eq!(
        one("console.log('😀a😀a'.replace(/a/g, \"[$`]\"))"),
        "😀[😀]😀[😀a😀]"
    );
    // empty matches at the end of an astral subject
    assert_eq!(one("console.log('a😀'.replace(/$/g, '-'))"), "a😀-");
}

#[test]
fn regexp_string_index_ascii_and_non_ascii_subjects() {
    // indexOf over non-ASCII text (BMP and astral), with and without a start index
    assert_eq!(one("var a='héllo wörld é'; var b='a😀b'; console.log(a.indexOf('ö'), a.indexOf('é', 2), b.indexOf('b'), b.indexOf('b', 2), a.indexOf('zz'), a.lastIndexOf('l'))"), "7 12 3 3 -1 9");
    // long subjects (over the ASCII-cache threshold): ASCII and non-ASCII, same shapes
    assert_eq!(one("var big='x'.repeat(300)+'é'+'y'.repeat(10); var big2='abc'.repeat(100); console.log(big.indexOf('y'), big.indexOf('é'), big2.indexOf('c', 250), big.indexOf('y', 302), big.lastIndexOf('x'))"), "301 300 251 302 299");
    assert_eq!(one("var s='ab'.repeat(200)+'c'; console.log(s.indexOf('c'), s.indexOf('b', 399), s.match(/c/).index, s.replace(/b/g,'').length)"), "400 399 400 201");
    // global exec loop with lastIndex over non-ASCII text
    assert_eq!(one("var r=/b/g; var out=[]; var m; var t='é b ébé b'; while((m=r.exec(t))!==null) out.push(m.index+':'+r.lastIndex); console.log(out.join(','), r.lastIndex)"), "2:3,5:6,8:9 0");
    // astral char: index/lastIndex in UTF-16 units, and a lastIndex inside a surrogate pair
    assert_eq!(one("var r2=/x/g; var m2=r2.exec('a😀x'); console.log(m2.index, r2.lastIndex); r2.lastIndex=2; console.log(r2.exec('a😀x').index, r2.lastIndex)"), "3 4|3 4");
    // sticky with lastIndex, ASCII and non-ASCII
    assert_eq!(one("var sy=/b/y; sy.lastIndex=1; console.log(sy.exec('ab')!==null, sy.lastIndex); var sy2=/b/y; sy2.lastIndex=2; console.log(sy2.exec('éb')===null, sy2.lastIndex)"), "true 2|true 0");
    // match / replace / search over non-ASCII subjects
    assert_eq!(one("console.log('é1 é22'.match(/\\d+/g).join(), 'ü-ö-ü'.replace(/-/g, '+'), 'é1 é22'.match(/\\d+/).index, 'ü1ö'.replace(/\\d/, '[$&]'), 'ü1ö'.search(/1/))"), "1,22 ü+ö+ü 1 ü[1]ö 1");
    assert_eq!(one("var rep='é-'.repeat(150)+'z'; console.log(rep.replace(/-/g,'+').length, rep.match(/z/).index, rep.replaceAll('é','e').indexOf('e-'))"), "301 300 0");
    // charCodeAt walks UTF-16 units of a non-ASCII string (surrogate halves, out of range)
    assert_eq!(one("var u='é😀x'; console.log(u.charCodeAt(0), u.charCodeAt(1), u.charCodeAt(2), u.charCodeAt(3), u.charCodeAt(4))"), "233 55357 56832 120 NaN");
}

#[test]
fn replace_all_empty_needle_multibyte() {
    // an empty needle matches at every UTF-16 unit boundary (no byte-stepping into a char)
    assert_eq!(one("console.log('héllo'.replaceAll('', 1))"), "1h1é1l1l1o1");
    assert_eq!(
        one("console.log('日本'.replaceAll('', '.'), 'héllo'.replace('', '1'))"),
        ".日.本. 1héllo"
    );
    // an astral char: the replacement goes between the surrogate halves
    assert_eq!(
        one("console.log(JSON.stringify('\\u{1F600}'.replaceAll('', '-')))"),
        "\"-\\ud83d-\\ude00-\""
    );
}

#[test]
fn split_empty_separator_astral() {
    assert_eq!(
        one("console.log(JSON.stringify('😀a'.split('')), 'héllo'.split('').join('|'))"),
        "[\"\\ud83d\",\"\\ude00\",\"a\"] h|é|l|l|o"
    );
}

#[test]
fn index_of_empty_needle_and_position_inside_pair() {
    assert_eq!(one("console.log('héllo'.indexOf(''), 'héllo'.indexOf('', 2), 'héllo'.indexOf('', 99), '😀a'.indexOf('', 1), '😀a'.indexOf('a', 1))"), "0 2 5 1 2");
}

#[test]
fn last_index_of_honours_position() {
    assert_eq!(one("console.log('héllo'.lastIndexOf(''), '😀a😀'.lastIndexOf(''), 'héllo'.lastIndexOf('l', 2), 'héllo'.lastIndexOf('l', -5), 'héllo'.lastIndexOf('l', NaN))"), "5 5 2 -1 3");
}

#[test]
fn pad_start_multibyte_filler() {
    // padding is counted in UTF-16 units, so an astral filler contributes its surrogate halves
    assert_eq!(one("console.log(JSON.stringify('x'.padStart(4, '😀')), 'é'.padStart(5, 'ö'), 'é'.padStart(3, 'ö'))"), "\"😀\\ud83dx\" ööööé ööé");
}

#[test]
fn ascii_flag_cache_tracks_the_subject() {
    let ascii: crate::JsStr = "a".repeat(300).into();
    assert!(ascii.is_ascii_cached());
    let mixed: crate::JsStr = format!("{}é", "a".repeat(299)).into();
    assert!(!mixed.is_ascii_cached());
    // the cache now holds `mixed`; the ASCII subject must not inherit its answer
    assert!(ascii.is_ascii_cached());
    assert!(!mixed.is_ascii_cached());
}

#[test]
fn json_dates_and_misc_builtins() {
    assert_eq!(one("console.log(JSON.stringify({a: [1, 'x', null, undefined, function(){}], b: undefined, c: {d: true}}), JSON.stringify([1, {a: 2}], null, 2).split('\\n').length, JSON.stringify('a\"b\\n'))"), "{\"a\":[1,\"x\",null,null,null],\"c\":{\"d\":true}} 6 \"a\\\"b\\n\"");
    assert_eq!(one("var v = JSON.parse('{\"a\":[1,2,{\"b\":null}],\"s\":\"x\\\\u0041\",\"n\":-1.5e2}'); console.log(v.a[2].b, v.s, v.n, JSON.stringify(v))"), "null xA -150 {\"a\":[1,2,{\"b\":null}],\"s\":\"xA\",\"n\":-150}");
    assert_eq!(one("try { JSON.parse('{bad') } catch (e) { console.log(e instanceof SyntaxError, e.name) }"), "true SyntaxError");
    assert_eq!(one("var d = new Date(Date.UTC(2024, 1, 29, 13, 5, 9, 7)); console.log(d.toISOString(), d.getUTCDay(), d.getTime(), new Date('2020-02-03').getTime(), JSON.stringify({d: new Date(0)}))"), "2024-02-29T13:05:09.007Z 4 1709211909007 1580688000000 {\"d\":\"1970-01-01T00:00:00.000Z\"}");
    assert_eq!(one("console.log([3, 1, 2].sort().join(), [10, 9, 1].sort().join(), [3, 1, 2].sort((a, b) => b - a).join(), ['b', undefined, 'a'].sort().length, [1, 2, 3].some(x => x > 2), [1, 2, 3].every(x => x > 2), [1, 2, 3].find(x => x > 1), [[1], [2]].map(x => x[0]).reverse().join(), [1, 2, 3, 4].splice(1, 2).join())"), "1,2,3 1,10,9 3,2,1 3 true false 2 2,1 2,3");
    assert_eq!(one("console.log((255).toString(16), (0.5).toFixed(2), (1234.5678).toFixed(1), Number.isInteger(5), parseFloat('3.14abc'), parseInt('0x1f'), encodeURIComponent('a b&c/d'), decodeURIComponent('%E3%81%82'), 'abc'.padStart(5, '*'), 'abc'.substring(2, 0))"), "ff 0.50 1234.6 true 3.14 31 a%20b%26c%2Fd あ **abc ab");
    assert_eq!(one("var f = function(a, b){ return this.x + a + b }; console.log(f.call({x: 1}, 2, 3), f.apply({x: 1}, [2, 3]), f.bind({x: 1}, 2)(3), Object.prototype.toString.call([]), (function(){ return typeof this }).call(undefined))"), "6 6 6 [object Array] object");
}

/// The shape of the real use case: a CommonJS package bundle whose exports are called from
/// "compiled" code with plain values, no JSON text and no handle table. Source mirrors the `tj`
/// fixture used in the Phase 0 measurements (`/home/fedora/work/thaw-tmp/tmp-run/jsr/proj/tj`).
#[test]
fn commonjs_package_exports_are_callable() {
    let bundle = r#"
        function fib(n) { return n < 2 ? n : fib(n - 1) + fib(n - 2); }
        exports.fib = fib;
        exports.fibq = function (n) {
          const f = (k) => (k < 2 ? k : f(k - 1) + f(k - 2));
          return [n].map((x) => f(x))[0];
        };
        exports.wc = function (s) {
          const m = {};
          for (const w of s.split(" ")) m[w] = (m[w] || 0) + 1;
          return Object.keys(m).length;
        };
        // an ms-like parser, without regexp
        exports.secs = function (str) {
          var parts = String(str).trim().split(' ');
          var n = parseInt(parts[0], 10);
          switch (parts[1]) { case 'min': return n * 60; case 'h': return n * 3600; case 'd': return n * 86400; default: return undefined; }
        };
    "#;
    let mut it = Interp::new();
    let exports = it.run_commonjs(bundle).expect("bundle evaluates");
    let n = |v: R<Value>| v.expect("call ok").as_number().expect("number");
    assert_eq!(
        n(it.call_export(&exports, "fib", &[Value::Number(20.0)])),
        6765.0
    );
    assert_eq!(
        n(it.call_export(&exports, "fibq", &[Value::Number(15.0)])),
        610.0
    );
    assert_eq!(
        n(it.call_export(&exports, "wc", &[Value::str("a b c a b d e f g a")])),
        7.0
    );
    assert_eq!(
        n(it.call_export(&exports, "secs", &[Value::str("2 d")])),
        172800.0
    );
    // a missing export is a TypeError, like in JS
    assert!(matches!(
        it.call_export(&exports, "nope", &[]),
        Err(Ctl::Throw(_))
    ));
}

pub(crate) const MINI: &str = r#"module.exports = (function(require){
var __thaw_bundle_factories = {
"p/index.js": function(module, exports, require, requireAsync, __filename, __dirname, __thaw_require) {
  var h = require('./h');
  exports.twice = function (x) { return h.dbl(x); };
  exports.greet = function (o) { return { msg: 'hi ' + o.name, tags: o.tags.map(function (t) { return t.toUpperCase(); }) }; };
  exports.boom = function () { throw new RangeError('nope'); };
  exports.VERSION = '1.0';
},
"p/h.js": function(module, exports) { exports.dbl = function (x) { return x * 2; }; },
"p/unused.js": function(module, exports) { function* g() {} },
};
var __thaw_bundle_require_maps = { "p/index.js": {"./h": "p/h.js"}, "p/h.js": {}, };
var __thaw_bundle_entry_key = "p/index.js";
})(globalThis.require);"#;

#[test]
fn package_host_loads_modules_and_exchanges_plain_data() {
    use crate::host::{HostError, Native, Package};
    let mut p = Package::load(MINI).expect("loads");
    assert_eq!(
        p.call("twice", &[Native::Number(21.0)]).ok(),
        Some(Native::Number(42.0))
    );
    let arg = Native::from_json(r#"{"name":"bo","tags":["a","b"]}"#)
        .ok()
        .unwrap();
    assert_eq!(
        p.call("greet", &[arg]).ok().unwrap().to_json(),
        r#"{"msg":"hi bo","tags":["A","B"]}"#
    );
    assert_eq!(p.get("VERSION").ok(), Some(Native::Str("1.0".into())));
    match p.call("boom", &[]) {
        Err(HostError::Thrown(m)) => assert_eq!(m, "RangeError: nope"),
        other => panic!("{other:?}"),
    }
    assert!(matches!(p.call("twice", &[]), Ok(Native::Number(n)) if n.is_nan()));
}

#[test]
fn package_host_reports_unsupported_constructs_by_name() {
    // Node 22 (CJS importer): `import('x')` of a bare name the bundle lacks REJECTS with ERR_MODULE_NOT_FOUND;
    // it used to be Unsupported "import()" at load.
    use crate::host::{Native, Package};
    let bundle = MINI.replace(
        "exports.VERSION = '1.0';",
        "exports.VERSION = '1.0'; exports.missing = function () { return import('x').then(null, function (e) { return e.code; }); };",
    );
    let mut p = Package::load(&bundle).expect("loads: import() rejects, it does not throw");
    assert!(matches!(p.call("missing", &[]), Ok(Native::Str(c)) if c == "ERR_MODULE_NOT_FOUND"));
}

#[test]
fn bundle_factory_import_rejects_with_node_codes() {
    // Node 22, recorded from a CJS importer (same codes from an ESM importer): each unmapped specifier rejects;
    // 123 is a bare name (ERR_MODULE_NOT_FOUND); Symbol() is a TypeError with no code. A mapped './h' still loads.
    use crate::host::Package;
    let bundle = MINI.replace(
        "exports.VERSION = '1.0';",
        "exports.VERSION = '1.0'; exports.codes = function () { return Promise.all(['/nonexistent-thaw-probe/outside.mjs', './missing.mjs', 'node:nonexistent', 'pkg-not-installed', 123, Symbol('s'), 'http://127.0.0.1:1/x.mjs', 'thaw-bundle:1:x/index.mjs'].map(function (s) { return import(s).then(function () { return 'resolved'; }, function (e) { return String(e.code); }); })); }; exports.mapped = function () { return import('./h').then(function (ns) { return ns.default.dbl(4); }); };",
    );
    let mut p = Package::load(&bundle).expect("loads");
    assert_eq!(
        p.call("codes", &[])
            .unwrap_or_else(|e| panic!("{e}"))
            .to_json(),
        r#"["ERR_MODULE_NOT_FOUND","ERR_MODULE_NOT_FOUND","ERR_UNKNOWN_BUILTIN_MODULE","ERR_MODULE_NOT_FOUND","ERR_MODULE_NOT_FOUND","undefined","ERR_UNSUPPORTED_ESM_URL_SCHEME","ERR_UNSUPPORTED_ESM_URL_SCHEME"]"#
    );
    assert_eq!(
        p.call("mapped", &[])
            .unwrap_or_else(|e| panic!("{e}"))
            .to_json(),
        "8"
    );
}

#[test]
fn c_abi_round_trips_json() {
    use std::ffi::{CStr, CString};
    let bundle = CString::new(MINI).unwrap();
    let handle = crate::host::thaw_tjs_load(bundle.as_ptr());
    assert!(handle >= 0);
    let (path, args) = (CString::new("twice").unwrap(), CString::new("[4]").unwrap());
    let out = crate::host::thaw_tjs_call(handle, path.as_ptr(), args.as_ptr());
    assert!(!out.is_null());
    // SAFETY: `out` was just returned by thaw_tjs_call and is freed exactly once below.
    unsafe {
        assert_eq!(CStr::from_ptr(out).to_str().unwrap(), "8");
        crate::host::thaw_tjs_free(out);
    }
    let missing = CString::new("missing").unwrap();
    assert!(crate::host::thaw_tjs_call(handle, missing.as_ptr(), args.as_ptr()).is_null());
    crate::host::thaw_tjs_unload(handle);
}

/// A native-addon package bundle: `.node` is loaded through thaw-js `require` (host.rs `addon_of`), and the
/// node-gyp-build style probes come with it (`__non_webpack_require__`, a dynamic require).
const NATIVE_ADDON_BUNDLE: &str = r#"module.exports = (function(require){
var __thaw_bundle_factories = {
"addon/index.js": function(module, exports, require) {
  var nodeRequire = typeof __webpack_require__ === 'function' ? __non_webpack_require__ : require;
  var native = require('./build/Release/addon.node');
  var other = require(exports.p);
  exports.value = function () { return [native, other, nodeRequire]; };
},
};
var __thaw_bundle_require_maps = { "addon/index.js": {}, };
var __thaw_bundle_entry_key = "addon/index.js";
})(globalThis.require);"#;

#[test]
fn scan_addon_mode_tolerates_native_loader_keys_only() {
    let blocked = crate::scan::scan_bundle(NATIVE_ADDON_BUNDLE).ok().unwrap();
    let names: Vec<&str> = blocked.blockers.keys().map(String::as_str).collect();
    // `require(exports.p)` is a bare computed spec: not a blocker, so no `require:dynamic` here
    assert_eq!(
        names,
        [
            "global:__non_webpack_require__",
            "require:./build/Release/addon.node",
        ]
    );
    // addon mode: the `.node` require, the webpack probe and the dynamic require beside it are the loader
    let addon = crate::scan::scan_addon_bundle(NATIVE_ADDON_BUNDLE)
        .ok()
        .unwrap();
    assert!(addon.is_clean(), "{:?}", addon.blockers);
    // a non-addon package with the same `.node` require stays blocked on the plain scan
    let plain = "module.exports = (function(require){ var __thaw_bundle_factories = { \"p/index.js\": function(module, exports, require) { exports.v = require('./build/Release/addon.node'); } }; var __thaw_bundle_require_maps = { \"p/index.js\": {} }; var __thaw_bundle_entry_key = \"p/index.js\"; })(globalThis.require);";
    let plain_report = crate::scan::scan_bundle(plain).ok().unwrap();
    assert!(!plain_report.is_clean());
    assert_eq!(
        plain_report
            .blockers
            .keys()
            .map(String::as_str)
            .collect::<Vec<_>>(),
        ["require:./build/Release/addon.node"]
    );
    // the addon-mode tolerance is scoped to native loader keys: an unclassifiable dynamic require with no `.node`
    // require beside it stays blocked in addon mode
    let dynamic_only = plain.replace(
        "require('./build/Release/addon.node')",
        "require(exports.p + './x' + exports.q)",
    );
    let report = crate::scan::scan_addon_bundle(&dynamic_only).ok().unwrap();
    assert_eq!(
        report
            .blockers
            .keys()
            .map(String::as_str)
            .collect::<Vec<_>>(),
        ["require:dynamic"]
    );
    let with_eval = NATIVE_ADDON_BUNDLE.replace(
        "exports.value = function ()",
        "exports.e = function (s) { return eval(s); };\n  exports.value = function ()",
    );
    let report = crate::scan::scan_addon_bundle(&with_eval).ok().unwrap();
    // a direct eval is no scan blocker any more (thaw-js serves it): the same bundle is clean
    assert!(report.is_clean(), "{:?}", report.blockers);
}

#[test]
fn scan_reports_reachable_blockers_only() {
    let clean = crate::scan::scan_bundle(MINI).ok().unwrap();
    assert!(clean.is_clean(), "{:?}", clean.blockers);
    assert_eq!((clean.factories_total, clean.factories_reachable), (3, 2)); // the unused generator is unreachable
    let blocked = MINI.replace("exports.VERSION = '1.0';", "exports.V = async () => await __thaw_probe.from('x'); var fs = require('fs'); label: for (;;) { break label; } if (typeof process !== 'undefined') {}");
    let r = crate::scan::scan_bundle(&blocked).ok().unwrap();
    let names: Vec<&str> = r.blockers.keys().map(String::as_str).collect();
    assert_eq!(names, ["global:__thaw_probe", "require:fs"]); // typeof-probed `process` and labels are not reported
    assert!(crate::scan::scan_bundle("var x = 1;").is_err());
}

/// `__thaw_gc` is a host global thaw-js now serves (it runs the cycle collector and releases collected native
/// references); an unknown `__thaw_*` name is still a blocker.
#[test]
fn scan_accepts_thaw_gc_and_still_blocks_unknown_host_globals() {
    let gc = MINI.replace(
        "exports.VERSION = '1.0';",
        "exports.collect = () => { __thaw_gc(); };",
    );
    let report = crate::scan::scan_bundle(&gc).ok().unwrap();
    assert!(report.is_clean(), "{:?}", report.blockers);
    let unknown = MINI.replace(
        "exports.VERSION = '1.0';",
        "exports.collect = () => { __thaw_probe(); };",
    );
    let report = crate::scan::scan_bundle(&unknown).ok().unwrap();
    assert!(report.blockers.contains_key("global:__thaw_probe"));
}

/// A three-module registry bundle: `p/index.js` (the given body), `p/b.js` (clean) and `p/c.js` (a blocker,
/// `process.dlopen`). The map of `p/index.js` lists both `./b` and `./c`, as a bundler's catch-all map does.
fn index_bundle(index_body: &str) -> String {
    r#"module.exports = (function(require) {
var __thaw_bundle_factories = {
"p/index.js": function(module, exports, require, requireAsync, __filename, __dirname, __thaw_require) {
INDEX
},
"p/b.js": function(module, exports, require, requireAsync, __filename, __dirname, __thaw_require) { exports.b = 1; },
"p/c.js": function(module, exports, require, requireAsync, __filename, __dirname, __thaw_require) { process.dlopen('x'); },
};
var __thaw_bundle_require_maps = { "p/index.js": {"./b": "p/b.js", "./c": "p/c.js"}, };
var __thaw_bundle_entry_key = "p/index.js";
})(globalThis.require);"#
        .replace("INDEX", index_body)
}

#[test]
fn reachability_follows_only_literal_specs_of_a_dynamic_require_factory() {
    let blockers = |src: &str| -> Vec<String> {
        crate::scan::scan_bundle(src)
            .ok()
            .unwrap()
            .blockers
            .into_keys()
            .collect()
    };
    let reached = |src: &str| -> Vec<String> {
        let parts = crate::scan::parse_bundle(src).ok().unwrap();
        crate::scan::reachable(&parts).into_iter().collect()
    };
    // a computed `require(n)` names nothing: the map entry `./c` is not followed, so c's blocker is gone
    let dynamic =
        index_bundle("var n = './b'; exports.v = require(n); exports.b = require('./b');");
    assert_eq!(blockers(&dynamic), Vec::<String>::new());
    assert_eq!(reached(&dynamic), ["p/b.js", "p/index.js"]);
    // a literal `require('./c')` beside it names c: c is reachable and blocks
    let named = index_bundle("var n = './b'; exports.v = require(n); exports.c = require('./c');");
    assert_eq!(blockers(&named), ["method:dlopen"]);
    assert!(reached(&named).contains(&"p/c.js".to_string()));
    // a template literal without holes names its spec too
    let templated =
        index_bundle("var n = './b'; exports.v = require(n); exports.c = require(`./c`);");
    assert_eq!(blockers(&templated), ["method:dlopen"]);
    // ESM edges (`__thaw_require`) are named the same way: a literal one keeps its target, a computed one names nothing
    let esm_named = index_bundle(
        "var n = './b'; exports.v = __thaw_require(n); exports.c = __thaw_require('./c');",
    );
    assert_eq!(blockers(&esm_named), ["method:dlopen"]);
    let esm_dynamic = index_bundle(
        "var n = './b'; exports.v = __thaw_require(n); exports.b = __thaw_require('./b');",
    );
    assert_eq!(blockers(&esm_dynamic), Vec::<String>::new());
    assert!(!reached(&esm_dynamic).contains(&"p/c.js".to_string()));
    // a factory without a dynamic require keeps following every map entry, as before
    let static_only = index_bundle("exports.b = require('./b');");
    assert_eq!(blockers(&static_only), ["method:dlopen"]);
    assert_eq!(reached(&static_only).len(), 3);
}

/// Like [`index_bundle`] with `p/lib/x.js` (a blocker) and a clean `p/other.js`; `map` is the map of `p/index.js`.
fn named_bundle(index_body: &str, map: &str) -> String {
    r#"module.exports = (function(require) {
var __thaw_bundle_factories = {
"p/index.js": function(module, exports, require, requireAsync, __filename, __dirname, __thaw_require) {
INDEX
},
"p/lib/x.js": function(module, exports, require, requireAsync, __filename, __dirname, __thaw_require) { process.dlopen('x'); },
"p/other.js": function(module, exports, require, requireAsync, __filename, __dirname, __thaw_require) { exports.o = 1; },
};
var __thaw_bundle_require_maps = { "p/index.js": MAP, };
var __thaw_bundle_entry_key = "p/index.js";
})(globalThis.require);"#
        .replace("INDEX", index_body)
        .replace("MAP", map)
}

#[test]
fn reachability_follows_the_entries_a_computed_spec_fragment_can_name() {
    let scan = |src: &str| crate::scan::scan_bundle(src).ok().unwrap();
    let reached = |src: &str| -> Vec<String> {
        let parts = crate::scan::parse_bundle(src).ok().unwrap();
        crate::scan::reachable(&parts).into_iter().collect()
    };
    let prefix_map = r#"{"./lib/x": "p/lib/x.js", "./other": "p/other.js"}"#;
    let suffix_map = r#"{"./lib/x.js": "p/lib/x.js", "./other.json": "p/other.js"}"#;
    // `'./lib/' + n` and its template form start with `./lib/`: `./lib/x` (a blocker) is named, `./other` is not
    for body in [
        "var n = 'x'; exports.v = require('./lib/' + n);",
        "var n = 'x'; exports.v = require(`./lib/${n}`);",
    ] {
        let src = named_bundle(body, prefix_map);
        let scan = scan(&src);
        assert!(scan.blockers.contains_key("method:dlopen"), "{body}");
        let keys = reached(&src);
        assert!(keys.contains(&"p/lib/x.js".to_string()), "{body}");
        assert!(!keys.contains(&"p/other.js".to_string()), "{body}");
    }
    // `name + '.js'` ends with `.js`: the start is unknown, so every entry ending in `.js` is named
    let src = named_bundle(
        "var n = './lib/x'; exports.v = require(n + '.js');",
        suffix_map,
    );
    let keys = reached(&src);
    assert!(keys.contains(&"p/lib/x.js".to_string()));
    assert!(!keys.contains(&"p/other.js".to_string()));
    assert!(scan(&src).blockers.contains_key("method:dlopen"));
    // a bare variable names nothing extra (the express `require(mod)` shape)
    let src = named_bundle("var n = 'x'; exports.v = require(n);", prefix_map);
    assert_eq!(reached(&src), ["p/index.js"]);
    assert!(scan(&src).blockers.is_empty());
    // fragments that do not tell which entries are named (a middle literal, a conditional, a call with a literal
    // argument) follow every entry
    for body in [
        "var n = 'x'; exports.v = require(n + './lib/' + n);",
        "var n = 'x'; exports.v = require(n ? './lib/x' : './other');",
        "var n = 'x'; exports.v = require(['./lib', n].join('/'));",
    ] {
        let keys = reached(&named_bundle(body, prefix_map));
        assert!(keys.contains(&"p/lib/x.js".to_string()), "{body}");
        assert!(keys.contains(&"p/other.js".to_string()), "{body}");
    }
    // an aliased require is not seen as a require call: the factory keeps following every entry
    let src = named_bundle(
        "var r = require; var n = 'x'; exports.v = r('./lib/' + n);",
        prefix_map,
    );
    let keys = reached(&src);
    assert!(keys.contains(&"p/lib/x.js".to_string()));
    assert!(keys.contains(&"p/other.js".to_string()));
}

#[test]
fn computed_require_is_no_blocker_when_its_spec_is_classified() {
    // a bare, prefix or suffix computed spec follows only the entries it can name; the blocked `p/lib/x.js` is not
    // among them, so the bundle is clean
    let prefix_map = r#"{"./lib/x": "p/other.js", "./other": "p/other.js"}"#;
    let suffix_map = r#"{"./lib/x.js": "p/other.js", "./other.json": "p/other.js"}"#;
    for (body, map) in [
        ("var n = 'x'; exports.v = require(n);", prefix_map),
        (
            "var n = 'x'; exports.v = require('./lib/' + n);",
            prefix_map,
        ),
        (
            "var n = 'x'; exports.v = require(`./lib/${n}`);",
            prefix_map,
        ),
        (
            "var n = './lib/x'; exports.v = require(n + '.js');",
            suffix_map,
        ),
    ] {
        let report = crate::scan::scan_bundle(&named_bundle(body, map))
            .ok()
            .unwrap();
        assert!(report.is_clean(), "{body}: {:?}", report.blockers);
    }
}

#[test]
fn computed_require_stays_a_blocker_when_its_spec_is_unclassifiable() {
    // no argument, a spread, and fragments the classifier cannot name: every entry is followed, so the map here is
    // clean and the only finding is `require:dynamic`
    let clean_map = r#"{"./lib/x": "p/other.js", "./other": "p/other.js"}"#;
    for body in [
        "exports.v = require();",
        "var xs = ['./b']; exports.v = require(...xs);",
        "var n = 'x'; exports.v = require(n + './lib/' + n);",
        "var n = 'x'; exports.v = require(n ? './lib/x' : './other');",
        "var n = 'x'; exports.v = require(['./lib', n].join('/'));",
    ] {
        let report = crate::scan::scan_bundle(&named_bundle(body, clean_map))
            .ok()
            .unwrap();
        assert_eq!(
            report
                .blockers
                .keys()
                .map(String::as_str)
                .collect::<Vec<_>>(),
            ["require:dynamic"],
            "{body}"
        );
    }
}

#[test]
fn join_or_resolve_with_a_literal_last_segment_is_a_suffix_spec() {
    let blockers = |code: &str| -> Vec<String> {
        crate::scan::scan_bundle(&one_module_bundle(code, ""))
            .ok()
            .unwrap()
            .blockers
            .into_keys()
            .collect()
    };
    // esbuild's install.js:3895 `require(path2.join(__dirname, "package.json"))`: the join ends with its literal last
    // segment, so it is a suffix spec (a non-blocker), not an unclassified one (`require:dynamic`)
    assert_eq!(
        blockers(r#"exports.p = require(path2.join(__dirname, "package.json"));"#),
        Vec::<String>::new()
    );
    assert_eq!(
        blockers(r#"exports.m = require(path.resolve(__dirname, './lib/main.js'));"#),
        Vec::<String>::new()
    );
    // a non-literal last argument names nothing extra: as before, bare and clean
    assert_eq!(
        blockers("exports.x = require(path2.join(__dirname, x));"),
        Vec::<String>::new()
    );
    // a literal that is not the last argument stays unclassified
    assert_eq!(
        blockers(r#"exports.x = require(path2.join("lib", x));"#),
        ["require:dynamic"]
    );
    // a last segment that names no entry (`..`, `.`, empty, a trailing `/`) stays unclassified
    for last in ["..", ".", "", "lib/", "lib/..", "lib/."] {
        let code = format!(r#"exports.x = require(path2.join(__dirname, "{last}"));"#);
        assert_eq!(blockers(&code), ["require:dynamic"], "{code}");
    }
}

#[test]
fn join_suffix_follows_only_the_entries_it_ends_with() {
    let reached = |src: &str| -> Vec<String> {
        let parts = crate::scan::parse_bundle(src).ok().unwrap();
        crate::scan::reachable(&parts).into_iter().collect()
    };
    // `./lib/x.js` is blocked (`process.dlopen`), `./other.json` is clean: only the entry a spec ends with is followed
    let map = r#"{"./lib/x.js": "p/lib/x.js", "./other.json": "p/other.js"}"#;
    let json = named_bundle(
        "exports.v = require(path.join(__dirname, 'other.json'));",
        map,
    );
    assert!(crate::scan::scan_bundle(&json).ok().unwrap().is_clean());
    let keys = reached(&json);
    assert!(keys.contains(&"p/other.js".to_string()));
    assert!(!keys.contains(&"p/lib/x.js".to_string()));
    let js = named_bundle(
        "exports.v = require(path.resolve(__dirname, './lib/x.js'));",
        map,
    );
    let keys = reached(&js);
    assert!(keys.contains(&"p/lib/x.js".to_string()));
    assert!(!keys.contains(&"p/other.js".to_string()));
    assert!(crate::scan::scan_bundle(&js)
        .ok()
        .unwrap()
        .blockers
        .contains_key("method:dlopen"));
}

/// Run `src` as a program (event loop included); console lines plus the exit code.
fn main_run(src: &str) -> (Vec<String>, i32) {
    main_run_after_gap(src, 0)
}

/// `main_run` with `gap_ms` of wall-clock time between interpreter install and the program's start
/// (what a loaded runner can stretch: prelude work, thread descheduling).
fn main_run_after_gap(src: &str, gap_ms: u64) -> (Vec<String>, i32) {
    let mut it = Box::new(Interp::new());
    std::thread::sleep(std::time::Duration::from_millis(gap_ms));
    let r = it.run_main(src);
    it.flush_partial();
    match r {
        Ok(code) => (it.out.clone(), code),
        Err(Ctl::Throw(v)) => {
            let mut out = it.out.clone();
            out.push(format!("Uncaught {}", it.to_str(&v)));
            (out, 1)
        }
        Err(_) => (it.out.clone(), -1),
    }
}

#[test]
fn nexttick_runs_before_promise_jobs_and_timers_last() {
    let (out, code) = main_run(
        "setTimeout(() => console.log('timer'), 0);
         setImmediate(() => console.log('immediate'));
         Promise.resolve().then(() => console.log('promise'));
         process.nextTick(() => console.log('tick'));
         queueMicrotask(() => console.log('microtask'));
         (async () => { console.log('async-sync'); await 0; console.log('async-resumed'); })();
         console.log('main');",
    );
    assert_eq!(
        out.join("|"),
        "async-sync|main|tick|promise|microtask|async-resumed|timer|immediate"
    );
    assert_eq!(code, 0);
}

#[test]
fn await_unwraps_values_and_throws_rejections() {
    let (out, _) = main_run(
        "async function f(x) { if (x) throw new RangeError('r'); return await Promise.resolve(7); }
         (async () => {
           console.log(await f(false));
           try { await f(true); } catch (e) { console.log(e.name); }
           try { await Promise.reject(3); } catch (e) { console.log('rejected', e); }
         })();",
    );
    assert_eq!(out.join("|"), "7|RangeError|rejected 3");
}

#[test]
fn rejected_await_in_try_catch_inside_timer_driven_async_listener() {
    // chokidar-shaped: an async listener awaits a stat-like promise that rejects from a
    // microtask, catches it, and defers a follow-up event through a timer (TJ168 section 2).
    // Expected output is what Node prints for the same program.
    let (out, code) = main_run(
        "var out = [];
         function statLike(p) {
           return new Promise(function (res, rej) {
             queueMicrotask(function () {
               if (p === 'missing') rej(Object.assign(new Error('ENOENT: no such file'), { code: 'ENOENT' }));
               else res({ size: 1 });
             });
           });
         }
         var listener = async function (path) {
           try {
             var s = await statLike(path);
             out.push('stat:' + s.size);
           } catch (e) {
             out.push('catch:' + e.code);
             setTimeout(function () { out.push('unlink:' + path); }, 150);
           }
         };
         setTimeout(function () { listener('missing'); }, 10);
         setTimeout(function () { listener('present'); }, 20);
         setTimeout(function () { console.log(out.join('|')); }, 400);",
    );
    assert_eq!(out.join("|"), "catch:ENOENT|stat:1|unlink:missing");
    assert_eq!(code, 0);
}

#[test]
fn many_concurrent_async_calls_and_never_settled_ones() {
    let (out, _) = main_run(
        "var n = 0; var gate = new Promise(function () {});
         for (var i = 0; i < 300; i++) (async () => { await 0; await null; n++; })();
         (async () => { await gate; console.log('unreachable'); })();
         setTimeout(() => console.log(n), 1);",
    );
    assert_eq!(out.join("|"), "300");
}

#[test]
fn exit_codes_and_unhandled_rejections() {
    assert_eq!(main_run("process.exit(4); console.log('no')"), (vec![], 4));
    assert_eq!(
        main_run("process.exitCode = 2; setTimeout(() => {}, 1)").1,
        2
    );
    let (out, code) = main_run("Promise.reject(new Error('boom'))");
    assert_eq!(
        (out.join("|"), code),
        ("Uncaught Error: boom".to_string(), 1)
    );
    // handled later in the same tick: not reported
    assert_eq!(
        main_run("var p = Promise.reject(1); p.catch(() => {})").1,
        0
    );
}

#[test]
fn timers_fire_in_expiry_order_and_intervals_repeat() {
    let (out, _) = main_run(
        "var n = 0; var h = setInterval(() => { console.log('i' + ++n); if (n == 2) clearInterval(h); }, 5);
         setTimeout(() => console.log('late'), 400);
         setTimeout(() => console.log('early'), 1);
         clearTimeout(setTimeout(() => console.log('never'), 2));",
    );
    assert_eq!(out.join("|"), "early|i1|i2|late");
}

#[test]
fn timer_base_is_script_start_not_interpreter_install() {
    // same program as timers_fire_in_expiry_order_and_intervals_repeat, but the program starts 450 ms
    // after the interpreter was installed: its timers must count from the program's start, so the
    // 5 ms interval still fires before the 400 ms timer
    let (out, _) = main_run_after_gap(
        "var n = 0; var h = setInterval(() => { console.log('i' + ++n); if (n == 2) clearInterval(h); }, 5);
         setTimeout(() => console.log('late'), 400);
         setTimeout(() => console.log('early'), 1);
         clearTimeout(setTimeout(() => console.log('never'), 2));",
        450,
    );
    assert_eq!(out.join("|"), "early|i1|i2|late");
}

#[test]
fn rejected_await_timers_count_from_script_start_after_a_gap() {
    // same program as rejected_await_in_try_catch_inside_timer_driven_async_listener, started 300 ms
    // after install: the 150 ms follow-up is armed after the 10/20 ms listeners run, so it must
    // still come before the 400 ms printer
    let (out, code) = main_run_after_gap(
        "var out = [];
         function statLike(p) {
           return new Promise(function (res, rej) {
             queueMicrotask(function () {
               if (p === 'missing') rej(Object.assign(new Error('ENOENT: no such file'), { code: 'ENOENT' }));
               else res({ size: 1 });
             });
           });
         }
         var listener = async function (path) {
           try {
             var s = await statLike(path);
             out.push('stat:' + s.size);
           } catch (e) {
             out.push('catch:' + e.code);
             setTimeout(function () { out.push('unlink:' + path); }, 150);
           }
         };
         setTimeout(function () { listener('missing'); }, 10);
         setTimeout(function () { listener('present'); }, 20);
         setTimeout(function () { console.log(out.join('|')); }, 400);",
        300,
    );
    assert_eq!(out.join("|"), "catch:ENOENT|stat:1|unlink:missing");
    assert_eq!(code, 0);
}

#[test]
fn timer_start_is_the_live_clock_at_the_call() {
    // the 2 ms timer is armed after 60 ms of busy work, so it is due 62 ms in: it runs after the
    // 5 ms timer armed before the busy work (Node prints A B)
    let (out, _) = main_run(
        "var s = Date.now();
         setTimeout(function () { console.log('A'); }, 5);
         while (Date.now() - s < 60);
         setTimeout(function () { console.log('B'); }, 2);",
    );
    assert_eq!(out.join("|"), "A|B");
}

#[test]
fn interval_rearm_start_is_read_before_the_callback() {
    // the interval's first run busy-waits 150 ms: its re-arm starts from the clock read before that
    // callback (due 100 ms), so the second run precedes the 150 ms timer (Node prints iv1 iv2 t).
    // The delays are five times the minimum so a scheduling stall on a loaded machine cannot reorder them.
    let (out, _) = main_run(
        "var n = 0; var h = setInterval(function () {
           console.log('iv' + ++n);
           if (n == 1) { var s = Date.now(); while (Date.now() - s < 150); }
           if (n == 2) clearInterval(h);
         }, 50);
         setTimeout(function () { console.log('t'); }, 150);",
    );
    assert_eq!(out.join("|"), "iv1|iv2|t");
}

#[test]
fn interval_rearm_start_is_live_not_turn_cached() {
    // a 1 ms timer busy-waits 400 ms in the first turn; the 2 ms interval runs after it in that same
    // turn and re-arms from the live clock (due ~402 ms in), so the 300 ms timer runs between its two
    // runs (Node prints iv1 t iv2). A re-arm from the turn's cached clock would be due at ~4 ms
    let (out, _) = main_run(
        "setTimeout(function () { var s = Date.now(); while (Date.now() - s < 400); }, 1);
         var n = 0; var h = setInterval(function () {
           console.log('iv' + ++n);
           if (n == 2) clearInterval(h);
         }, 2);
         setTimeout(function () { console.log('t'); }, 300);",
    );
    assert_eq!(out.join("|"), "iv1|t|iv2");
}

#[test]
fn timer_created_in_callback_after_busy_wait_uses_live_clock() {
    // inside a 1 ms callback: arm a 40 ms timer, busy-wait 60 ms, then arm a 5 ms timer. The 5 ms one
    // is due ~65 ms in, after the 40 ms timer (Node prints t40 x)
    let (out, _) = main_run(
        "setTimeout(function () {
           setTimeout(function () { console.log('t40'); }, 40);
           var s = Date.now(); while (Date.now() - s < 60);
           setTimeout(function () { console.log('x'); }, 5);
         }, 1);",
    );
    assert_eq!(out.join("|"), "t40|x");
}

#[test]
fn immediate_runs_before_a_one_ms_interval_second_tick() {
    // a 1 ms interval armed by the main script re-arms from the live clock, so its second tick is due
    // only in a later loop turn, after the check phase runs the immediate (Node: the immediate is
    // recorded before tick 2)
    let (out, _) = main_run(
        "var n = 0; var h = setInterval(function () {
           console.log('tick' + (++n));
           if (n == 2) clearInterval(h);
         }, 1);
         setImmediate(function () { console.log('imm'); });",
    );
    let pos = |name: &str| out.iter().position(|l| l == name).unwrap();
    assert!(pos("imm") < pos("tick2"), "order was {}", out.join("|"));
}

#[test]
fn zero_delay_timer_from_main_still_runs_before_immediate() {
    // a main-script timer of 0 ms is due on the first turn, ahead of setImmediate
    let (out, _) = main_run(
        "setImmediate(function () { console.log('imm'); });
         setTimeout(function () { console.log('t0'); }, 0);",
    );
    assert_eq!(out.join("|"), "t0|imm");
}

#[test]
fn refresh_uses_live_clock() {
    // inside a 1 ms callback: arm a 20 ms timer and a 40 ms timer, busy-wait 30 ms, then refresh the
    // 20 ms one: it is due ~51 ms in, after the 40 ms timer (Node prints b a)
    let (out, _) = main_run(
        "setTimeout(function () {
           var a = setTimeout(function () { console.log('a'); }, 20);
           setTimeout(function () { console.log('b'); }, 40);
           var s = Date.now(); while (Date.now() - s < 30);
           a.refresh();
         }, 1);",
    );
    assert_eq!(out.join("|"), "b|a");
}

#[test]
fn async_package_exports_are_awaited_by_the_host() {
    use crate::host::{HostError, Native, Package};
    let bundle = MINI.replace(
        "exports.VERSION = '1.0';",
        "exports.slow = async function (x) { await new Promise(function (r) { setTimeout(r, 2); }); return x + 1; };
         exports.bad = async function () { throw new TypeError('nope'); };",
    );
    let mut p = Package::load(&bundle).unwrap();
    match p.call("slow", &[Native::Number(41.0)]) {
        Ok(Native::Number(n)) => assert_eq!(n, 42.0),
        other => panic!("{:?}", other.err()),
    }
    assert!(matches!(p.call("bad", &[]), Err(HostError::Thrown(m)) if m.contains("nope")));
}

#[test]
fn user_iterables_work_in_for_of_spread_destructuring_and_array_from() {
    let src = "var it = { [Symbol.iterator]() { var i = 0; return { next() { return i < 3 ? { value: i++, done: false } : { value: undefined, done: true }; } }; } };
               var out = []; for (var x of it) out.push(x);
               var [a, b] = it;
               console.log(out.join(), [...it].join(), a + b, Array.from(it).join(), new Set(it).size, Math.max(...it));";
    assert_eq!(one(src), "0,1,2 0,1,2 1 0,1,2 3 2");
}

#[test]
fn objects_convert_through_to_primitive() {
    assert_eq!(
        one("var o = { valueOf() { return 42; }, toString() { return 's'; } };
             var p = { [Symbol.toPrimitive](h) { return h; } };
             var d = new Date(1000);
             console.log(o + 1, `${o}`, o > 41, o == 42, +p, `${p}`, p + '', d < new Date(2000), typeof (d + 1), d - 1)"),
        "43 s true true NaN string default true string 999"
    );
}

#[test]
fn typed_arrays_wrap_values_and_share_their_buffer() {
    assert_eq!(
        one("var b = new ArrayBuffer(4), u8 = new Uint8Array(b), u32 = new Uint32Array(b);
             u32[0] = 0x01020304; var c = new Uint8ClampedArray([300, -1, 1.5]);
             console.log(u8.join(), c.join(), new Int8Array([200])[0], u8.subarray(1, 3).length, u8.buffer === b, Buffer.from('hi').toString('hex'), new TextDecoder().decode(new TextEncoder().encode('é')))"),
        "4,3,2,1 255,0,2 -56 2 true 6869 é"
    );
}

#[test]
fn typed_array_with_returns_a_new_array_of_the_same_kind() {
    assert_eq!(one("console.log(new Float64Array([1.5, 2, NaN]).with(0, 2).join(), new Float64Array([1.5, 2, NaN]).with(-1, 7)[2], new Uint8Array(2).with(0, 300)[0])"), "2,2,NaN 7 44");
    // the original is untouched, and a Buffer gives a plain Uint8Array (TypedArrayCreateSameType)
    assert_eq!(one("var a = new Uint8Array([1, 2]), b = a.with(0, 9); console.log(a[0], b[0], b !== a, b.buffer === a.buffer, Buffer.from([1, 2, 3]).with(-1, 9).constructor.name)"), "1 9 true false Uint8Array");
}

#[test]
fn typed_array_with_range_and_coercion() {
    assert_eq!(one("try { new Uint8Array(2).with(5, 1) } catch (e) { console.log(e.name + ': ' + e.message) }"), "RangeError: Invalid typed array index");
    assert_eq!(one("try { new BigInt64Array(2).with(5, 5) } catch (e) { console.log(e.name + ': ' + e.message) }"), "TypeError: Cannot convert 5 to a BigInt");
    assert_eq!(one("console.log(new BigInt64Array([1n, 2n]).with(-1, '5')[1], new Uint8Array(2).with(1.7, 9)[1])"), "5n 9");
}

#[test]
fn typed_array_canonical_numeric_keys_are_integer_indexed_not_ordinary() {
    assert_eq!(
        one("var s = new Uint8Array(3); s[-1] = 5; s['1.5'] = 1; s['-0'] = 2; s.foo = 4;
             console.log(s[-1], s['1.5'], s['-0'], Object.keys(s).join(), -1 in s, '1.5' in s, s.hasOwnProperty('-1'), s.hasOwnProperty(0), s.foo, s['01']);"),
        "undefined undefined undefined 0,1,2,foo false false false true 4 undefined"
    );
}

#[test]
fn typed_array_invalid_numeric_key_define_throws_and_delete_follows_validity() {
    assert_eq!(
        one("var t = new Uint8Array(2);
             try { Object.defineProperty(t, '-1', {value: 1}); } catch (e) { console.log(e.constructor.name, e.message); }
             console.log(Reflect.defineProperty(t, '1.5', {value: 1}), Reflect.set(t, '-1', 3), Reflect.get(t, '-1'), delete t[-1], delete t[0]);"),
        "TypeError Invalid typed array index|false true undefined true false"
    );
}

#[test]
fn bigint_and_buffer_canonical_numeric_keys_are_integer_indexed() {
    assert_eq!(
        one("var b = new BigInt64Array(2); b[-1] = 5n; b['1.5'] = 1n;
             console.log(b[-1], b['1.5'], Object.keys(b).join(), -1 in b);
             var f = Buffer.from([1, 2]); f[-1] = 9; f.x = 3;
             console.log(f[-1], Object.keys(f).join(), JSON.stringify(f));"),
        "undefined undefined 0,1 false|undefined 0,1,x {\"type\":\"Buffer\",\"data\":[1,2]}"
    );
}

#[test]
fn dataview_is_an_array_buffer_view() {
    assert_eq!(
        one("var b = new ArrayBuffer(4), d = new DataView(b, 1, 2);
             console.log(ArrayBuffer.isView(d), ArrayBuffer.isView(new Uint8Array(1)), ArrayBuffer.isView(b), ArrayBuffer.isView({}), ArrayBuffer.isView(null), ArrayBuffer.isView.name, ArrayBuffer.isView.length)"),
        "true true false false false isView 1"
    );
}

#[test]
fn dataview_util_types_agree_with_is_view() {
    assert_eq!(
        one(
            "var d = new DataView(new ArrayBuffer(4), 1, 2), t = globalThis.__thaw_util_types;
             console.log(t.isArrayBufferView(d), t.isTypedArray(d), t.isDataView(d))"
        ),
        "true false true"
    );
}

#[test]
fn timers_expose_promisify_custom_accessor_like_node() {
    assert_eq!(
        one(
            "var c = Symbol.for('nodejs.util.promisify.custom'), d = Object.getOwnPropertyDescriptor(setTimeout, c);
             console.log(typeof setTimeout[c], typeof setImmediate[c], typeof setInterval[c], typeof d.get, d.set, d.enumerable, d.configurable, setTimeout[c] === setTimeout[c])"
        ),
        "function function undefined function undefined true false true"
    );
}

#[test]
fn dataview_structured_clone_keeps_window_and_shares_cloned_buffer() {
    assert_eq!(
        one("var b = new ArrayBuffer(8), d = new DataView(b, 2, 4); d.setUint8(0, 9);
             var c = structuredClone(d);
             console.log(c instanceof DataView, c.byteOffset, c.byteLength, c.getUint8(0), c.buffer !== b, c.buffer.byteLength)"),
        "true 2 4 9 true 8"
    );
}

#[test]
fn dataview_constructor_nan_offset_is_zero_and_ranges_throw() {
    assert_eq!(
        one("var b = new ArrayBuffer(8);
             console.log(new DataView(b, NaN).byteOffset, new DataView(b, NaN, NaN).byteLength);
             try { new DataView(b, 9); } catch (e) { console.log(e.message); }
             try { new DataView(b, 0, 20); } catch (e) { console.log(e.message); }"),
        "0 0|Start offset 9 is outside the bounds of the buffer|Invalid DataView length 20"
    );
}

#[test]
fn typed_arrays_iterate_in_for_of_spread_array_from_and_entries() {
    assert_eq!(
        one("var u = new Uint8Array([7, 8]), out = [];
             for (var x of u) out.push(x);
             var f = new Float64Array([1.5, 2.5]);
             console.log(out.join(), [...f].join(), Array.from(u).join(), Array.from(u.entries()).join(';'), [...u.keys()].join())"),
        "7,8 1.5,2.5 7,8 0,7;1,8 0,1"
    );
}

#[test]
fn typed_array_symbol_iterator_is_the_values_function() {
    assert_eq!(
        one("var it = new Uint8Array([7, 8])[Symbol.iterator]();
             var a = it.next(), b = it.next(), c = it.next();
             var TP = Object.getPrototypeOf(Uint8Array.prototype);
             console.log(a.value, b.value, c.done, TP[Symbol.iterator] === TP.values, Float32Array.prototype[Symbol.iterator] === TP.values)"),
        "7 8 true true true"
    );
}

#[test]
fn buffer_iterates_like_a_uint8array() {
    assert_eq!(
        one("var b = Buffer.from([104, 105]), out = [];
             for (var x of b) out.push(x);
             console.log(out.join(), [...b].join(), Array.from(b).join())"),
        "104,105 104,105 104,105"
    );
}

#[test]
fn url_parses_and_resolves_relative_references() {
    assert_eq!(
        one(
            "var u = new URL('../x?a=1#h', 'http://User@Example.com:80/p/q/r');
             u.searchParams.append('b', 'c d');
             console.log(u.href, u.host, new URL('http://a.b:8080').port, URL.canParse('nope'))"
        ),
        "http://User@example.com/p/x?a=1&b=c+d#h example.com 8080 false"
    );
}

#[test]
fn methods_do_not_bind_their_own_name_but_named_function_expressions_do() {
    assert_eq!(
        one("function clone(x) { return 'outer' + x; }
             class A { clone(x) { return clone(x); } }
             var o = { clone(x) { return clone(x); } };
             var f = function self(n) { return n ? self(n - 1) + 1 : 0; };
             console.log(new A().clone(1), o.clone(2), f(3))"),
        "outer1 outer2 3"
    );
}

#[test]
fn native_base_classes_can_be_extended() {
    assert_eq!(
        one("class S extends Set { total() { var t = 0; this.forEach(function (v) { t += v; }); return t; } }
             var s = new S([1, 2, 3]); s.add(4);
             class E extends Error { constructor(m) { super(m); this.name = 'E'; } }
             class P extends Promise {}
             console.log(s.size, s.total(), s instanceof Set, s instanceof S, new E('x').message, new E('x') instanceof Error)"),
        "4 10 true true x true"
    );
}

#[test]
fn date_local_time_follows_the_process_zone_and_normalises_overflow() {
    // the zone is process-wide, so only zone-independent identities are asserted here
    assert_eq!(
        one("var d = new Date(2020, 0, 31, 12); d.setMonth(1);
             console.log(d.getMonth(), d.getDate(), new Date(2020, 11, 31, 23, 59).getFullYear(), new Date(d.getTime()).getTime() === d.getTime(),
               Date.UTC(2020, 0, 1), Date.parse('2020-01-02T03:04:05Z'), isNaN(Date.parse('2020-13-01')), new Date(2020, 0, 1).getTimezoneOffset() === -new Date(2020, 0, 1).getTimezoneOffset() * -1)"),
        "2 2 2020 true 1577836800000 1577934245000 true true"
    );
}

/// A bundle whose `module.exports` is itself the function, like `ms` or `minimist`.
const CALLABLE_EXPORTS: &str = r#"module.exports = (function(require){
var __thaw_bundle_factories = {
"p/index.js": function(module, exports, require) {
  module.exports = function pkg(x) { return x + 1; };
  module.exports.named = function (o) { return { n: o.n * 2 }; };
},
};
var __thaw_bundle_require_maps = { "p/index.js": {}, };
var __thaw_bundle_entry_key = "p/index.js";
})(globalThis.require);"#;

fn typed_call(symbol: &str, args: &str) -> Result<String, String> {
    use crate::host::{thaw_tjs_call_typed_result, ThawResult};
    use std::ffi::{CStr, CString};
    let (symbol, args) = (CString::new(symbol).unwrap(), CString::new(args).unwrap());
    let ThawResult { value, error } = thaw_tjs_call_typed_result(symbol.as_ptr(), args.as_ptr());
    let take = |p: *mut std::ffi::c_char| {
        // SAFETY: `thaw_arena::owned_string` returns a NUL-terminated string we own.
        let text = unsafe { CStr::from_ptr(p) }.to_string_lossy().into_owned();
        unsafe { thaw_arena::destroy_string(p) };
        text
    };
    if error.is_null() {
        Ok(take(value))
    } else {
        Err(take(error))
    }
}

#[test]
fn typed_abi_registers_packages_and_calls_exports_by_symbol() {
    use crate::host::thaw_tjs_register;
    use std::ffi::CString;
    let (mini, callable) = (
        CString::new(MINI).unwrap(),
        CString::new(CALLABLE_EXPORTS).unwrap(),
    );
    assert_eq!(thaw_tjs_register(c"mini".as_ptr(), mini.as_ptr()), 1);
    assert_eq!(
        thaw_tjs_register(c"callable".as_ptr(), callable.as_ptr()),
        1
    );
    assert_eq!(typed_call("mini::twice", "[21]"), Ok("42".into()));
    assert_eq!(
        typed_call("mini::greet", r#"[{"name":"bo","tags":["a"]}]"#),
        Ok(r#"{"msg":"hi bo","tags":["A"]}"#.into())
    );
    // `module.exports` is the function itself: the export name does not exist as a property
    assert_eq!(typed_call("callable::pkg", "[1]"), Ok("2".into()));
    assert_eq!(
        typed_call("callable::named", r#"[{"n":4}]"#),
        Ok(r#"{"n":8}"#.into())
    );
}

#[test]
fn typed_abi_reports_js_exceptions_and_unroutable_calls_as_errors() {
    use crate::host::thaw_tjs_register;
    use std::ffi::CString;
    let mini = CString::new(MINI).unwrap();
    assert_eq!(thaw_tjs_register(c"mini-errors".as_ptr(), mini.as_ptr()), 1);
    assert_eq!(
        typed_call("mini-errors::boom", "[]"),
        Err("RangeError: nope".into())
    );
    assert!(typed_call("never-loaded::f", "[]")
        .unwrap_err()
        .contains("not loaded"));
    assert!(typed_call("mini-errors::twice", "{}")
        .unwrap_err()
        .contains("array"));
    assert_eq!(
        typed_call("\u{1}thaw-js: `x` cannot cross", "[]"),
        Err("thaw-js: `x` cannot cross".into())
    );
}

const NULL_PROTO_EXPORTS: &str = r#"module.exports = (function(require){
var __thaw_bundle_factories = {
"p/index.js": function(module, exports, require) {
  module.exports.mk = function () { var o = Object.create(null); o.a = 1; o.n = Object.create(null); return o; };
  module.exports.plain = function () { return { a: 1 }; };
},
};
var __thaw_bundle_require_maps = { "p/index.js": {}, };
var __thaw_bundle_entry_key = "p/index.js";
})(globalThis.require);"#;

#[test]
fn typed_abi_marks_null_prototype_objects_on_the_wire() {
    use crate::host::thaw_tjs_register;
    use std::ffi::CString;
    let bundle = CString::new(NULL_PROTO_EXPORTS).unwrap();
    assert_eq!(thaw_tjs_register(c"nullp".as_ptr(), bundle.as_ptr()), 1);
    // nested and top-level null-prototype objects carry the marker; a plain object does not
    assert_eq!(
        typed_call("nullp::mk", "[]"),
        Ok(r#"{"a":1,"n":{"__thaw_tjs_nullproto__":true},"__thaw_tjs_nullproto__":true}"#.into())
    );
    assert_eq!(typed_call("nullp::plain", "[]"), Ok(r#"{"a":1}"#.into()));
}

#[test]
fn value_op_skips_a_namespace_segment_that_module_exports_lacks() {
    use crate::host::thaw_tjs_register;
    use std::ffi::CString;
    // `export = NS`: module.exports is the namespace, so `NS.enc.Hex` must read `enc.Hex`
    let bundle = r#"module.exports = (function(require){
var __thaw_bundle_factories = { "ns/index.js": function(module, exports, require) {
  module.exports = { enc: { Hex: { x: 1 } } };
}, };
var __thaw_bundle_require_maps = { "ns/index.js": {}, };
var __thaw_bundle_entry_key = "ns/index.js";
})(globalThis.require);"#;
    let (name, source) = (CString::new("ns").unwrap(), CString::new(bundle).unwrap());
    assert_eq!(thaw_tjs_register(name.as_ptr(), source.as_ptr()), 1);
    assert_eq!(
        class_call("$value$ns::NS.enc.Hex$arity0", "[]", 0, false).unwrap(),
        r#"{"x":1}"#
    );
}

#[test]
fn value_op_misses_on_an_esmodule_bundle_are_undefined_not_the_cyclic_exports() {
    use crate::host::thaw_tjs_register;
    use std::ffi::CString;
    // process-like: module.exports, default and __esModule all point back at the object
    let bundle = r#"module.exports = (function(require){
var __thaw_bundle_factories = { "esm/index.js": function(module, exports, require) {
  var o = { a: 1 }; o.default = o; o.__esModule = true; module.exports = o;
}, };
var __thaw_bundle_require_maps = { "esm/index.js": {}, };
var __thaw_bundle_entry_key = "esm/index.js";
})(globalThis.require);"#;
    let (name, source) = (
        CString::new("esm_undef").unwrap(),
        CString::new(bundle).unwrap(),
    );
    assert_eq!(thaw_tjs_register(name.as_ptr(), source.as_ptr()), 1);
    // a missing member is undefined (Node: `process.connected` in a primary); top level JSON is `null`
    assert_eq!(
        class_call("$value$esm_undef::connected$arity0", "[]", 0, false),
        Ok("null".into())
    );
    assert_eq!(
        class_call("$value$esm_undef::a$arity0", "[]", 0, false),
        Ok("1".into())
    );
}

#[test]
fn value_op_miss_on_a_plain_export_eq_bundle_still_returns_the_whole_exports() {
    use crate::host::thaw_tjs_register;
    use std::ffi::CString;
    // `export = value` without __esModule: a missing one-segment name falls back to the object
    let bundle = r#"module.exports = (function(require){
var __thaw_bundle_factories = { "cjs/index.js": function(module, exports, require) {
  module.exports = { a: 1 };
}, };
var __thaw_bundle_require_maps = { "cjs/index.js": {}, };
var __thaw_bundle_entry_key = "cjs/index.js";
})(globalThis.require);"#;
    let (name, source) = (
        CString::new("cjs_miss").unwrap(),
        CString::new(bundle).unwrap(),
    );
    assert_eq!(thaw_tjs_register(name.as_ptr(), source.as_ptr()), 1);
    assert_eq!(
        class_call("$value$cjs_miss::missing$arity0", "[]", 0, false),
        Ok(r#"{"a":1}"#.into())
    );
}

#[test]
fn value_op_miss_on_an_esmodule_bundle_with_a_callable_default_returns_the_default() {
    use crate::host::thaw_tjs_register;
    use std::ffi::CString;
    let bundle = r#"module.exports = (function(require){
var __thaw_bundle_factories = { "cdef/index.js": function(module, exports, require) {
  module.exports = { default: function () { return 7; }, __esModule: true };
}, };
var __thaw_bundle_require_maps = { "cdef/index.js": {}, };
var __thaw_bundle_entry_key = "cdef/index.js";
})(globalThis.require);"#;
    let (name, source) = (CString::new("cdef").unwrap(), CString::new(bundle).unwrap());
    assert_eq!(thaw_tjs_register(name.as_ptr(), source.as_ptr()), 1);
    // the callable default wins: a handle to it, not the undefined marker or the module object
    let handle = class_call("$value$cdef::missing$arity0", "[]", 0, true).unwrap();
    assert!(handle.parse::<i64>().is_ok(), "{handle}");
}

#[test]
fn node_crypto_bundle_exposes_module_level_subtle_as_webcrypto_subtle() {
    use crate::host::thaw_tjs_register;
    use std::ffi::CString;
    // the node:crypto bundle shape: an __esModule bundle over the crypto stand-in object
    let bundle = r#"module.exports = (function(require){
var __thaw_bundle_factories = { "crypto_esm/index.js": function(module, exports, require) {
  module.exports = globalThis.__thaw_crypto_module; module.exports.default = module.exports; module.exports.__esModule = true;
}, };
var __thaw_bundle_require_maps = { "crypto_esm/index.js": {}, };
var __thaw_bundle_entry_key = "crypto_esm/index.js";
})(globalThis.require);"#;
    let (name, source) = (
        CString::new("crypto_esm").unwrap(),
        CString::new(bundle).unwrap(),
    );
    assert_eq!(thaw_tjs_register(name.as_ptr(), source.as_ptr()), 1);
    // Node 22: `crypto.subtle` is the module-level `crypto.webcrypto.subtle`, an object, never undefined
    let subtle = class_call("$value$crypto_esm::subtle$arity0", "[]", 0, false).unwrap();
    assert_ne!(subtle, "null", "module-level subtle is missing");
}

#[test]
fn error_wire_framed_strings_revive_as_error_objects() {
    use crate::host::thaw_tjs_register;
    use std::ffi::CString;
    let bundle = r#"module.exports = (function(require){
var __thaw_bundle_factories = { "fr/index.js": function(module, exports, require) {
  exports.t = function (e) { return (e instanceof Error) + "|" + e.name + "|" + e.message + "|" + e.code; };
  exports.kind = function (e) { return typeof e; };
  exports.rethrow = function (e) { if (e instanceof Error) throw e; return "kept"; };
}, };
var __thaw_bundle_require_maps = { "fr/index.js": {}, };
var __thaw_bundle_entry_key = "fr/index.js";
})(globalThis.require);"#;
    let (name, source) = (CString::new("fr").unwrap(), CString::new(bundle).unwrap());
    assert_eq!(thaw_tjs_register(name.as_ptr(), source.as_ptr()), 1);
    // legacy `\u{1}Name\u{1}message` framing
    assert_eq!(
        typed_call("fr::t", r#"["\u0001Error\u0001boom"]"#),
        Ok(r#""true|Error|boom|undefined""#.into())
    );
    // `\u{3}code` suffix becomes `.code`
    assert_eq!(
        typed_call("fr::t", r#"["\u0001Error\u0001boom\u0003E42"]"#),
        Ok(r#""true|Error|boom|E42""#.into())
    );
    // tagged `E1` frame (`\u{1e}E1:<units>:-:<message>`)
    assert_eq!(
        typed_call("fr::t", r#"["\u0001Error\u0001\u001eE1:4:-:boom"]"#),
        Ok(r#""true|Error|boom|undefined""#.into())
    );
    // a framed error thrown by a handler is the same Error the compiled side sent (`emit('error', e)` rethrow)
    assert!(typed_call("fr::rethrow", r#"["\u0001Error\u0001boom"]"#)
        .unwrap_err()
        .contains("boom"));
    // plain strings stay strings: no leading U+0001, or a lone U+0001 with no closing frame delimiter
    assert_eq!(
        typed_call("fr::kind", r#"["a\u0001Error\u0001boom"]"#),
        Ok(r#""string""#.into())
    );
    assert_eq!(
        typed_call("fr::kind", r#"["\u0001x"]"#),
        Ok(r#""string""#.into())
    );
}

/// Node 22.23.1 records for an Error with an extra own property and a `cause`:
/// `Object.keys` is `["extra"]`, `JSON.stringify` is `{"extra":1}`, and the cause descriptor is
/// `{"value":"x","writable":true,"enumerable":false,"configurable":true}`.
#[test]
fn native_error_frames_keep_one_object_per_id_and_hide_the_id_and_restore_cause() {
    use crate::host::thaw_tjs_register;
    use std::ffi::CString;
    let bundle = r#"module.exports = (function(require){
var __thaw_bundle_factories = { "ei/index.js": function(module, exports, require) {
  exports.same = function (a, b) { return String(a === b); };
  exports.keys = function (e) { return Object.keys(e).join(","); };
  exports.json = function (e) { return JSON.stringify(e); };
  exports.cause = function (e) { return String(e.cause); };
  exports.causeEnum = function (e) { return String(Object.prototype.propertyIsEnumerable.call(e, "cause")); };
  exports.causeMsg = function (e) { return String(e.cause && e.cause.message) + "|" + String(e.cause instanceof Error); };
}, };
var __thaw_bundle_require_maps = { "ei/index.js": {}, };
var __thaw_bundle_entry_key = "ei/index.js";
})(globalThis.require);"#;
    let (name, source) = (CString::new("ei").unwrap(), CString::new(bundle).unwrap());
    assert_eq!(thaw_tjs_register(name.as_ptr(), source.as_ptr()), 1);
    // `\u{5}` bag with the native identity `\0id` (JSON-escaped in the argument text)
    let frame = |id: u32, bag: &str| {
        format!(r#""\u0001Error\u0001\u001eE1:4:-:boom\u0005{{\"\\u0000id\":{id}{bag}}}""#)
    };
    // the same native Error crossing twice is one object
    let args = format!("[{},{}]", frame(4096, ""), frame(4096, ""));
    assert_eq!(typed_call("ei::same", &args), Ok(r#""true""#.into()));
    let args = format!("[{},{}]", frame(4096, ""), frame(8192, ""));
    assert_eq!(typed_call("ei::same", &args), Ok(r#""false""#.into()));
    // the id is not an own enumerable key and not JSON; the extra property is
    let extra = r#",\"extra\":1"#;
    assert_eq!(
        typed_call("ei::keys", &format!("[{}]", frame(4096, extra))),
        Ok(r#""extra""#.into())
    );
    assert_eq!(
        typed_call("ei::json", &format!("[{}]", frame(4096, extra))),
        Ok(r#""{\"extra\":1}""#.into())
    );
    // the `\u{2}cause` bag entry becomes a non-enumerable own `cause`
    let cause = r#",\"\\u0002cause\":\"why\""#;
    assert_eq!(
        typed_call("ei::cause", &format!("[{}]", frame(4097, cause))),
        Ok(r#""why""#.into())
    );
    assert_eq!(
        typed_call("ei::causeEnum", &format!("[{}]", frame(4097, cause))),
        Ok(r#""false""#.into())
    );
    // a `\u{2}` cause segment in the frame suffix is restored as a tagged Error
    let nested = r#""\u0001Error\u0001\u001eE1:4:-:boom\u0002\u0001Error\u0001\u001eE1:2:-:in""#;
    assert_eq!(
        typed_call("ei::causeMsg", &format!("[{nested}]")),
        Ok(r#""in|true""#.into())
    );
}

/// A `\u{2}cause` bag entry that is the handle marker of a live slot is that slot's value (`===`).
#[test]
fn native_error_cause_marker_of_a_live_slot_is_the_slot_value() {
    use crate::host::{thaw_tjs_new_function, thaw_tjs_register};
    use std::ffi::CString;
    let bundle = r#"module.exports = (function(require){
var __thaw_bundle_factories = { "eic/index.js": function(module, exports, require) {
  exports.sameCause = function (e, f) { return String(e.cause === f) + "|" + String(e.cause && e.cause.message); };
  exports.causeText = function (e) { return String(e.cause); };
}, };
var __thaw_bundle_require_maps = { "eic/index.js": {}, };
var __thaw_bundle_entry_key = "eic/index.js";
})(globalThis.require);"#;
    let (name, source) = (CString::new("eic").unwrap(), CString::new(bundle).unwrap());
    assert_eq!(thaw_tjs_register(name.as_ptr(), source.as_ptr()), 1);
    let body = CString::new(r#"["return 1"]"#).unwrap();
    let live = thaw_tjs_new_function(body.as_ptr()).value;
    let cause = format!(r#",\"\\u0002cause\":{{\"__thaw_tjs_handle__\":{live}}}"#);
    let frame =
        format!(r#""\u0001Error\u0001\u001eE1:4:-:boom\u0005{{\"\\u0000id\":4098{cause}}}""#);
    assert_eq!(
        typed_call(
            "eic::sameCause",
            &format!("[{frame},{{\"__thaw_tjs_handle__\":{live}}}]")
        ),
        Ok(r#""true|undefined""#.into())
    );
    // a marker whose slot is gone keeps its raw text
    let dead = r#",\"\\u0002cause\":{\"__thaw_tjs_handle__\":999999}"#;
    let frame =
        format!(r#""\u0001Error\u0001\u001eE1:4:-:boom\u0005{{\"\\u0000id\":4099{dead}}}""#);
    assert_eq!(
        typed_call("eic::causeText", &format!("[{frame}]")),
        Ok(r#""{\"__thaw_tjs_handle__\":999999}""#.into())
    );
}

/// `err.k = v` and `delete err.k` on a cached native Error reach the native side table as JSON writes, in
/// order; a function value does not. A bag entry applied on a crossing (`code`) is not written back, and an
/// object without the hidden `\0id` writes nothing.
#[test]
fn native_error_property_writes_reach_the_native_side_table() {
    use crate::host::{thaw_tjs_register, NATIVE_ERROR_WRITES};
    use std::ffi::CString;
    let bundle = r#"module.exports = (function(require){
var __thaw_bundle_factories = { "nwt/index.js": function(module, exports, require) {
  exports.write = function (e) { e.extra = {a:1}; e.tag = "s"; delete e.extra; e.cb = function () {}; e.n = 2; return "ok"; };
  exports.code = function (e) { return String(e.code); };
  exports.plain = function (o) { o.x = 1; return "ok"; };
}, };
var __thaw_bundle_require_maps = { "nwt/index.js": {}, };
var __thaw_bundle_entry_key = "nwt/index.js";
})(globalThis.require);"#;
    let (name, source) = (CString::new("nwt").unwrap(), CString::new(bundle).unwrap());
    assert_eq!(thaw_tjs_register(name.as_ptr(), source.as_ptr()), 1);
    let take_writes = || {
        NATIVE_ERROR_WRITES
            .with(|log| log.borrow_mut().take())
            .unwrap_or_default()
    };
    let start_recording = || NATIVE_ERROR_WRITES.with(|log| *log.borrow_mut() = Some(Vec::new()));

    start_recording();
    let frame = r#""\u0001Error\u0001boom\u0005{\"\\u0000id\":4098}""#;
    assert_eq!(
        typed_call("nwt::write", &format!("[{frame}]")),
        Ok(r#""ok""#.into())
    );
    assert_eq!(
        take_writes(),
        [
            r#"set 4098 extra {"a":1}"#,
            r#"set 4098 tag "s""#,
            "delete 4098 extra",
            "set 4098 n 2",
        ]
    );

    // the bag `code` is applied on each crossing (cached object, same id) and is not echoed back
    start_recording();
    let coded = r#""\u0001Error\u0001boom\u0005{\"\\u0000id\":4099,\"code\":\"C\"}""#;
    assert_eq!(
        typed_call("nwt::code", &format!("[{coded}]")),
        Ok(r#""C""#.into())
    );
    assert_eq!(
        typed_call("nwt::code", &format!("[{coded}]")),
        Ok(r#""C""#.into())
    );
    assert_eq!(take_writes(), Vec::<String>::new());

    // a plain object has no `\0id`: its writes are not native
    start_recording();
    assert_eq!(typed_call("nwt::plain", "[{}]"), Ok(r#""ok""#.into()));
    assert_eq!(take_writes(), Vec::<String>::new());
}

/// `thaw_tjs_exception_native_token` reads the hidden native id of a thrown Error back to the live
/// native packet it was built from; 0 for anything else, and 0 once the packet is gone.
#[test]
fn native_error_token_round_trips_through_the_hidden_id() {
    use crate::host::{thaw_tjs_error_from_tagged_handle, thaw_tjs_exception_native_token};
    use std::ffi::CString;
    let identity = 0x7f00_0010_usize;
    let (id, packet) =
        thaw_arena::exception::register_packet(thaw_arena::exception::ExceptionPacket {
            id: 0,
            pending: 0,
            native_text: 0,
            native_error_identity: identity,
            object: 0,
            native: 0,
            aggregate: 0,
            tag: 0,
            number: 0,
            bigint: 0,
            boolean: 0,
            _roots: Vec::new(),
            _owned_bytes: Vec::new(),
            _leases: Vec::new(),
        })
        .unwrap();
    let framed = CString::new(format!(
        "\u{1}Error\u{1}\u{1e}E1:4:-:boom\u{5}{{\"\\u0000id\":{identity}}}"
    ))
    .unwrap();
    let made = thaw_tjs_error_from_tagged_handle(framed.as_ptr());
    assert!(made.error.is_null());
    assert_eq!(thaw_tjs_exception_native_token(made.value), id);
    // a plain Error (no hidden id) has no native token
    let plain = CString::new("\u{1}Error\u{1}boom").unwrap();
    let plain = thaw_tjs_error_from_tagged_handle(plain.as_ptr());
    assert_eq!(thaw_tjs_exception_native_token(plain.value), 0);
    // not an object at all
    assert_eq!(thaw_tjs_exception_native_token(0), 0);
    drop(packet);
    assert_eq!(thaw_tjs_exception_native_token(made.value), 0);
}

/// Two crossings of one native Error id (`\0id` in the bag) yield the same JS Error object.
#[test]
fn tagged_error_text_with_one_native_id_is_one_error_object() {
    use crate::host::{handle_value, thaw_tjs_error_from_tagged_handle};
    use std::ffi::CString;
    let identity = 0x7f00_0020_usize;
    let text = CString::new(format!(
        "\u{1}Error\u{1}\u{1e}E1:4:-:boom\u{5}{{\"\\u0000id\":{identity}}}"
    ))
    .unwrap();
    let first = thaw_tjs_error_from_tagged_handle(text.as_ptr());
    let second = thaw_tjs_error_from_tagged_handle(text.as_ptr());
    assert!(first.error.is_null() && second.error.is_null());
    let (Some(Value::Object(a)), Some(Value::Object(b))) = (
        handle_value(first.value as u64),
        handle_value(second.value as u64),
    ) else {
        panic!("both crossings should be Error objects");
    };
    assert!(Rc::ptr_eq(&a, &b));
}

/// A packet built from a native Error identity (`native_error_identity`), as a native throw publishes it.
fn identified_packet(
    identity: usize,
    tag: i64,
    object: usize,
) -> thaw_arena::exception::ExceptionPacket {
    let mut packet = primitive_exception_packet(tag, 0.0, 0, false, object);
    packet.native_error_identity = identity;
    packet
}

/// Runs a native throw's callback result (`text`, carrying `packet`) through `take_callback_result` on the
/// default realm, with every outside `Rc` of the packet dropped. Returns the thrown value and its hidden
/// `\0pkt` property.
fn thrown_through_callback(
    packet: thaw_arena::exception::ExceptionPacket,
    text: &[u8],
) -> (Value, Value) {
    let pointer = thaw_arena::owned_string(text);
    let (_, packet) = thaw_arena::exception::register_packet(packet).unwrap();
    assert!(thaw_arena::bind_owned_exception(pointer, packet));
    crate::host::with_package(crate::host::default_realm(), |p| {
        let thrown = match crate::host::take_callback_result(&mut p.interp, pointer) {
            Err(Ctl::Throw(v)) => v,
            _ => panic!("expected a throw"),
        };
        let pkt = p
            .interp
            .get(&thrown, "\u{0}pkt")
            .unwrap_or(Value::Undefined);
        Ok((thrown, pkt))
    })
    .unwrap_or_else(|_| panic!("the default realm is unavailable"))
}

/// A native Error thrown through a callback keeps its packet: the carrier names it with a hidden `\0pkt`,
/// the native token resolves to it after the caller's `Rc` is gone, and one framed native Error crossing
/// twice is one object.
#[test]
fn native_error_throw_carrier_keeps_its_packet() {
    use crate::host::{store_handle, thaw_tjs_exception_native_token};
    let identity = 0x7f00_0020_usize;
    let (first, pkt) =
        thrown_through_callback(identified_packet(identity, 4, 0), b"\x02\x01Error\x01boom");
    let Value::Number(id) = pkt else {
        panic!("the thrown carrier has no hidden \\0pkt");
    };
    let id = id as u64;
    assert!(thaw_arena::exception::is_live(id));
    let handle = store_handle(crate::host::default_realm(), first.clone()) as u64;
    assert_eq!(thaw_tjs_exception_native_token(handle), id);
    let (second, _) =
        thrown_through_callback(identified_packet(identity, 4, 0), b"\x02\x01Error\x01boom");
    assert!(
        matches!((&first, &second), (Value::Object(a), Value::Object(b)) if Rc::ptr_eq(a, b)),
        "the same native Error must be the same thrown object"
    );
}

/// An untracked plain object thrown from a native callback keeps a live packet on its placeholder carrier,
/// so the native side can restore the original value by token.
#[test]
fn native_thrown_object_carrier_names_its_packet() {
    use crate::host::{store_handle, thaw_tjs_exception_native_token};
    let (thrown, pkt) = thrown_through_callback(
        primitive_exception_packet(7, 0.0, 0, false, 0x1234),
        b"\x02[native exception value]",
    );
    assert!(matches!(thrown, Value::Object(_)));
    let Value::Number(id) = pkt else {
        panic!("the thrown carrier has no hidden \\0pkt");
    };
    let id = id as u64;
    assert!(thaw_arena::exception::is_live(id));
    let handle = store_handle(crate::host::default_realm(), thrown) as u64;
    assert_eq!(thaw_tjs_exception_native_token(handle), id);
}

/// A packet retained by a thrown carrier is released by `thaw_tjs_release_all_handles`.
#[test]
fn release_all_drops_packets_retained_by_thrown_carriers() {
    let (_, pkt) = thrown_through_callback(
        identified_packet(0x7f00_0030, 4, 0),
        b"\x02\x01Error\x01gone",
    );
    let Value::Number(id) = pkt else {
        panic!("the thrown carrier has no hidden \\0pkt");
    };
    let id = id as u64;
    assert!(thaw_arena::exception::is_live(id));
    crate::host::thaw_tjs_release_all_handles();
    assert!(!thaw_arena::exception::is_live(id));
}

/// The hidden `\0pkt` id of a thrown carrier.
fn carrier_packet_id(pkt: Value) -> u64 {
    let Value::Number(id) = pkt else {
        panic!("the thrown carrier has no hidden \\0pkt");
    };
    id as u64
}

/// The id of the packet an owned error string is bound to, if any.
fn bound_packet_id(error: *const std::ffi::c_char) -> Option<u64> {
    thaw_arena::owned_exception(error).map(|packet| packet.id)
}

/// The failed-call result of `thrown`, classified and built the way a failed thaw-js call builds it.
fn error_result_of(thrown: Value) -> crate::host::ThawResult {
    crate::host::with_package(crate::host::default_realm(), |p| {
        let error = crate::host::classify(&mut p.interp, Ctl::Throw(thrown)).to_string();
        Ok(crate::host::graph_result(Err(error)))
    })
    .unwrap_or_else(|_| panic!("the default realm is unavailable"))
}

/// T1: the error string of a failed call keeps the packet of the carrier it was classified from.
#[test]
fn carrier_error_string_keeps_its_packet() {
    let (thrown, pkt) = thrown_through_callback(
        identified_packet(0x7f00_0040, 4, 0),
        b"\x02\x01Error\x01boom",
    );
    let id = carrier_packet_id(pkt);
    let result = error_result_of(thrown);
    assert_eq!(bound_packet_id(result.error), Some(id));
}

/// T2: `thaw_tjs_frame_error` hands the packet over to the framed string it returns.
#[test]
fn carrier_error_keeps_its_packet_through_frame_error() {
    let (thrown, pkt) = thrown_through_callback(
        identified_packet(0x7f00_0041, 4, 0),
        b"\x02\x01Error\x01boom",
    );
    let id = carrier_packet_id(pkt);
    let result = error_result_of(thrown);
    // SAFETY: `result.error` is an owned string from `graph_result`, used only here.
    let framed = unsafe { crate::host::thaw_tjs_frame_error(result.error) };
    assert_eq!(bound_packet_id(framed), Some(id));
    let text = unsafe { std::ffi::CStr::from_ptr(framed) }.to_string_lossy();
    assert!(text.starts_with("\u{1}Error\u{1}"), "not framed: {text:?}");
}

/// A native callback that throws a string reaches the engine as that string (tag 4), not as an Error built from
/// its text; a framed native Error text still becomes an Error.
#[test]
fn native_string_throw_through_a_callback_stays_a_string() {
    let mut packet = primitive_exception_packet(4, 0.0, 0, false, 0);
    packet.native_text = 1;
    let (thrown, _) = thrown_through_callback(packet, b"\x02str");
    assert!(matches!(&thrown, Value::Str(s) if &**s == "str"));
    let mut framed = primitive_exception_packet(4, 0.0, 0, false, 0);
    framed.native_text = 1;
    let (thrown, _) = thrown_through_callback(framed, b"\x02\x01Error\x01boom");
    assert!(matches!(thrown, Value::Object(_)));
}

/// A thrown primitive keeps its type through the error string: the packet names the tag and payload, so the
/// native catch sees the number / string / `undefined` / `null`, not the text of its conversion.
#[test]
fn thrown_primitives_bind_a_primitive_packet() {
    for (value, tag) in [
        (Value::Number(17.0), 1),
        (Value::Bool(true), 3),
        (Value::str("\u{1}Error\u{1}framed lookalike"), 4),
        (Value::Undefined, 5),
        (Value::Null, 6),
    ] {
        let result = error_result_of(value);
        // taken, so no packet is left bound when this thread's locals are destroyed
        let packet = thaw_arena::take_owned_exception(result.error).expect("a primitive packet");
        assert_eq!(packet.tag, tag);
    }
    let result = error_result_of(Value::Number(17.0));
    let packet = thaw_arena::take_owned_exception(result.error).unwrap();
    assert_eq!(f64::from_bits(packet.number), 17.0);
}

/// T3: a plain Error classified after a carrier, with no call in between, binds no stale packet.
#[test]
fn plain_error_after_carrier_has_no_packet() {
    let (thrown, _) = thrown_through_callback(
        identified_packet(0x7f00_0042, 4, 0),
        b"\x02\x01Error\x01boom",
    );
    let result = crate::host::with_package(crate::host::default_realm(), |p| {
        let _ = crate::host::classify(&mut p.interp, Ctl::Throw(thrown));
        let Err(plain) = p.interp.throw_error::<()>("Error", "a") else {
            panic!("throw_error did not throw");
        };
        let error = crate::host::classify(&mut p.interp, plain).to_string();
        Ok(crate::host::graph_result(Err(error)))
    })
    .unwrap_or_else(|_| panic!("the default realm is unavailable"));
    assert_eq!(bound_packet_id(result.error), None);
}

/// A tracked original object restored from a tag-7 packet keeps that packet: the thrown object names it in a
/// hidden `\0pkt`, the native token resolves to the object, and a second hop's error string binds the packet.
#[test]
fn restored_original_object_keeps_its_packet() {
    use crate::host::{store_handle, thaw_tjs_exception_native_token};
    let mut it = Interp::new();
    let Ok(Value::Object(original)) = it.run("({ code: 'ERR_BAD_REQUEST' })") else {
        panic!("object literal did not evaluate to an object");
    };
    let handle = store_handle(
        crate::host::default_realm(),
        Value::Object(original.clone()),
    ) as u64;
    let (thrown, pkt) = thrown_through_callback(
        primitive_exception_packet(7, 0.0, handle as i64, false, 0x1234),
        b"\x02[native exception value]",
    );
    assert!(matches!(&thrown, Value::Object(o) if Rc::ptr_eq(o, &original)));
    let id = carrier_packet_id(pkt);
    assert!(thaw_arena::exception::is_live(id));
    assert_eq!(thaw_tjs_exception_native_token(handle), id);
    let result = error_result_of(thrown);
    assert_eq!(bound_packet_id(result.error), Some(id));
}

/// The packet hidden on a restored original object is not visible to `Object.keys` or `JSON.stringify`.
#[test]
fn restored_original_packet_is_invisible() {
    use crate::host::store_handle;
    let mut it = Interp::new();
    let Ok(Value::Object(original)) = it.run("({ code: 'ERR_BAD_REQUEST' })") else {
        panic!("object literal did not evaluate to an object");
    };
    let handle = store_handle(crate::host::default_realm(), Value::Object(original)) as u64;
    let (thrown, _) = thrown_through_callback(
        primitive_exception_packet(7, 0.0, handle as i64, false, 0x1234),
        b"\x02[native exception value]",
    );
    let keys = crate::host::with_package(crate::host::default_realm(), |p| {
        Ok(p.interp.own_keys(&thrown))
    })
    .unwrap_or_else(|_| panic!("the default realm is unavailable"));
    assert_eq!(
        keys.iter().map(|k| &**k).collect::<Vec<&str>>(),
        vec!["code"]
    );
    let Ok(stringify) = it.run("(o) => JSON.stringify(o)") else {
        panic!("stringify did not evaluate");
    };
    let Ok(Value::Str(text)) = it.call(&stringify, &Value::Undefined, &[thrown]) else {
        panic!("JSON.stringify did not return a string");
    };
    assert_eq!(&*text, "{\"code\":\"ERR_BAD_REQUEST\"}");
}

/// The helper both callback result paths call: a restored original names its packet in `\0pkt` and keeps it
/// alive, and a non-object original is left alone.
#[test]
fn retain_restored_packet_binds_and_keeps_the_packet() {
    let mut it = Interp::new();
    let Ok(original) = it.run("({ code: 'ERR_BAD_REQUEST' })") else {
        panic!("object literal did not evaluate to an object");
    };
    let (_, packet) = thaw_arena::exception::register_packet(primitive_exception_packet(
        7, 0.0, 0, false, 0x1234,
    ))
    .unwrap();
    let id = packet.id;
    crate::host::retain_restored_packet(&mut it, Some(packet), &original);
    let pkt = it.get(&original, "\u{0}pkt").unwrap_or(Value::Undefined);
    assert_eq!(carrier_packet_id(pkt), id);
    assert!(thaw_arena::exception::is_live(id));
    crate::host::retain_restored_packet(&mut it, None, &Value::Number(1.0));
    assert_eq!(it.own_keys(&original), vec![Rc::from("code")]);
}

/// T4: an untracked plain object thrown through a callback (tag 7) keeps its packet on the error string.
#[test]
fn untracked_carrier_error_string_keeps_its_packet() {
    let (thrown, pkt) = thrown_through_callback(
        primitive_exception_packet(7, 0.0, 0, false, 0x1234),
        b"\x02[native exception value]",
    );
    let id = carrier_packet_id(pkt);
    let result = error_result_of(thrown);
    assert_eq!(bound_packet_id(result.error), Some(id));
}

/// Node 22.23.1: `Object.keys(e)` is `["extra"]`, `JSON.stringify(e)` is `{"extra":1}` and the cause
/// is a non-enumerable own data property (the source of the `keys`/`json`/`cause` checks above).
#[test]
fn error_extra_props_and_cause_enumerate_like_node() {
    assert_eq!(
        one(r#"const e = new Error('m', { cause: 'x' }); e.extra = 1;
Object.defineProperty(e, 'hid', { value: 2, enumerable: false });
console.log(JSON.stringify(Object.keys(e)), JSON.stringify(e), JSON.stringify(Object.getOwnPropertyDescriptor(e, 'cause')));"#),
        r#"["extra"] {"extra":1} {"value":"x","writable":true,"enumerable":false,"configurable":true}"#
    );
    assert_eq!(
        one("const c = new Error('m2', { cause: new Error('in') }); console.log(JSON.stringify(Object.keys(c)), c.cause.message, Object.getOwnPropertyDescriptor(c, 'cause').enumerable)"),
        "[] in false"
    );
}

thread_local! {
    /// The argument JSON of the last `capture_adapter` call.
    static CAPTURED_ARGS: std::cell::RefCell<String> = const { std::cell::RefCell::new(String::new()) };
}

/// Records its argument JSON, so a test can see what compiled code is handed.
unsafe extern "C" fn capture_adapter(
    _context: *const std::ffi::c_void,
    args: *const std::ffi::c_char,
) -> *mut std::ffi::c_char {
    let text = unsafe { std::ffi::CStr::from_ptr(args) }
        .to_str()
        .unwrap()
        .to_string();
    CAPTURED_ARGS.with(|c| *c.borrow_mut() = text);
    thaw_arena::owned_string("null")
}

#[test]
fn a_registered_callback_slot_is_never_shared_across_threads() {
    use crate::host::thaw_tjs_register_callback;
    let register = || thaw_tjs_register_callback(capture_adapter as *const _, std::ptr::null(), 1);
    let here = register();
    assert_eq!(register(), here, "the same thread dedupes");
    let there = std::thread::spawn(register).join().unwrap();
    assert_ne!(
        there, here,
        "another thread must not reuse this thread's slot"
    );
}

#[test]
fn error_frame_handed_back_to_compiled_callback_keeps_frame() {
    use crate::host::{thaw_tjs_register_callback, Native, Package};
    let capture = thaw_tjs_register_callback(capture_adapter as *const _, std::ptr::null(), 1);
    let bundle = r#"module.exports = (function(require){
var __thaw_bundle_factories = { "rt/index.js": function(module, exports, require) {
  exports.pass = function (cb, e) { cb(e); return 1; };
}, };
var __thaw_bundle_require_maps = { "rt/index.js": {}, };
var __thaw_bundle_entry_key = "rt/index.js";
})(globalThis.require);"#;
    let mut p = Package::load(bundle).expect("loads");
    // a compiled Error (framed string) emitted through JS and handed back to a compiled callback:
    // the callback gets the same frame, which the compiled side revives as an Error again
    let frame = "\u{1}RangeError\u{1}boom";
    assert_eq!(
        p.call(
            "pass",
            &[callback_marker(capture), Native::Str(frame.into())]
        )
        .ok(),
        Some(Native::Number(1.0))
    );
    let got = CAPTURED_ARGS.with(|c| c.borrow().clone());
    assert_eq!(
        Native::from_json(&got).unwrap(),
        Native::Array(vec![Native::Str(frame.into())])
    );
    // a plain object with a `message` is not an Error: it crosses as an object
    let plain = Native::Object(vec![("message".into(), Native::Str("boom".into()))]);
    p.call("pass", &[callback_marker(capture), plain.clone()])
        .ok();
    let got = CAPTURED_ARGS.with(|c| c.borrow().clone());
    assert_eq!(Native::from_json(&got).unwrap(), Native::Array(vec![plain]));
}

thread_local! {
    /// `(json, error)` of each `record_settle` call, in order.
    static SETTLED: RefCell<Vec<(Option<String>, Option<String>)>> = const { RefCell::new(Vec::new()) };
}

/// Records what a watched promise settled with.
extern "C" fn record_settle(
    _context: *mut std::ffi::c_void,
    json: *const std::ffi::c_char,
    error: *const std::ffi::c_char,
) {
    let text = |p: *const std::ffi::c_char| {
        (!p.is_null()).then(|| {
            unsafe { std::ffi::CStr::from_ptr(p) }
                .to_string_lossy()
                .into_owned()
        })
    };
    SETTLED.with(|s| s.borrow_mut().push((text(json), text(error))));
}

#[test]
fn pending_promise_settles_through_its_watch_after_a_later_call() {
    use crate::host::{thaw_tjs_register, thaw_tjs_watch_promise};
    use std::ffi::CString;
    let bundle = r#"module.exports = (function(require){
var __thaw_bundle_factories = { "pend/index.js": function(module, exports, require) {
  exports.later = function () { return new Promise(function (r) { globalThis.fire = r; }); };
  exports.fire = function (v) { globalThis.fire(v); };
  exports.later2 = function () { return new Promise(function (_, j) { globalThis.fail = j; }); };
  exports.boom = function (v) { globalThis.fail(new Error(v)); };
  exports.now = function () { return Promise.resolve(1); };
  var ran = "";
  exports.ticking = function () {
    process.nextTick(function () { ran += "tick;"; });
    return Promise.resolve(1);
  };
  exports.ran = function () { return ran; };
  exports.onTick = function () { return new Promise(function (r) { process.nextTick(r, 5); }); };
}, };
var __thaw_bundle_require_maps = { "pend/index.js": {}, };
var __thaw_bundle_entry_key = "pend/index.js";
})(globalThis.require);"#;
    let (name, source) = (CString::new("pend").unwrap(), CString::new(bundle).unwrap());
    assert_eq!(thaw_tjs_register(name.as_ptr(), source.as_ptr()), 1);
    // a still-pending promise comes back as its handle, not as "never settled"
    let marker = typed_call("\u{4}pend::later", "[]").expect("pending marker");
    let id: i64 = marker
        .strip_prefix(r#"{"__thaw_tjs_pending__":"#)
        .and_then(|rest| rest.strip_suffix('}'))
        .expect("marker shape")
        .parse()
        .expect("handle id");
    SETTLED.with(|s| s.borrow_mut().clear());
    thaw_tjs_watch_promise(id, std::ptr::null_mut(), record_settle);
    // nothing settles until a later thaw-js call resolves the promise; the call drains the watch
    assert!(SETTLED.with(|s| s.borrow().is_empty()));
    typed_call("pend::fire", "[42]").expect("fire");
    crate::host::js_turn_hook();
    assert_eq!(
        SETTLED.with(|s| s.borrow().clone()),
        vec![(Some("42".to_string()), None)]
    );
    // a rejection settles with the framed Error
    let marker = typed_call("\u{4}pend::later2", "[]").expect("pending marker");
    let id: i64 = marker
        .strip_prefix(r#"{"__thaw_tjs_pending__":"#)
        .and_then(|rest| rest.strip_suffix('}'))
        .expect("marker shape")
        .parse()
        .expect("handle id");
    SETTLED.with(|s| s.borrow_mut().clear());
    thaw_tjs_watch_promise(id, std::ptr::null_mut(), record_settle);
    typed_call("pend::boom", r#"["boom"]"#).expect("boom");
    crate::host::js_turn_hook();
    let settled = SETTLED.with(|s| s.borrow().clone());
    assert_eq!(settled.len(), 1);
    assert_eq!(settled[0].0, None);
    assert!(
        settled[0]
            .1
            .as_deref()
            .is_some_and(|e| e.starts_with("\u{1}Error\u{1}boom")),
        "{settled:?}"
    );
    // an already-resolved promise is awaited as before: the marker never appears
    assert_eq!(typed_call("\u{4}pend::now", "[]"), Ok("1".into()));
    // a queued tick does not run inside a call that unwraps a settled promise
    assert_eq!(typed_call("\u{4}pend::ticking", "[]"), Ok("1".into()));
    assert_eq!(typed_call("pend::ran", "[]"), Ok("\"\"".into()));
    // a promise that only a tick fulfils is still unwrapped
    assert_eq!(typed_call("\u{4}pend::onTick", "[]"), Ok("5".into()));
}

/// A nested await in one realm waits on a promise that only another realm's timer resolves (hono awaiting a body
/// that `@hono/node-server`'s socket delivers): the wait must drive the other realm, not report "never settled".
#[test]
fn nested_await_drives_the_timer_of_another_realm() {
    use crate::host::thaw_tjs_register;
    use std::ffi::CString;
    let bundle = |name: &str, body: &str| {
        format!(
            r#"module.exports = (function(require){{
var __thaw_bundle_factories = {{ "{name}/index.js": function(module, exports, require) {{ {body} }}, }};
var __thaw_bundle_require_maps = {{ "{name}/index.js": {{}}, }};
var __thaw_bundle_entry_key = "{name}/index.js";
}})(globalThis.require);"#
        )
    };
    let a = bundle(
        "wa",
        "exports.f = async function () { return await new Promise(function (r) { globalThis.nestedWaiters = [r]; }); };",
    );
    let b = bundle(
        "wb",
        "var t = setInterval(function () { var w = globalThis.nestedWaiters; if (w && w.length) { clearInterval(t); w.shift()(5); } }, 5);",
    );
    for (n, src) in [("wa", a), ("wb", b)] {
        let (name, source) = (CString::new(n).unwrap(), CString::new(src).unwrap());
        assert_eq!(thaw_tjs_register(name.as_ptr(), source.as_ptr()), 1);
    }
    assert_eq!(typed_call("wa::f", "[]"), Ok("5".into()));
}

#[test]
fn pending_promise_settles_in_the_event_loop_without_a_later_call() {
    use crate::host::{thaw_tjs_register, thaw_tjs_run_event_loop, thaw_tjs_watch_promise};
    use std::ffi::CString;
    let bundle = r#"module.exports = (function(require){
var __thaw_bundle_factories = { "loop/index.js": function(module, exports, require) {
  exports.later = function () { return new Promise(function (r) { globalThis.waiters = (globalThis.waiters || []).concat([r]); }); };
  exports.arm = function (v) { setTimeout(function () { globalThis.waiters.shift()(v); }, 0); };
}, };
var __thaw_bundle_require_maps = { "loop/index.js": {}, };
var __thaw_bundle_entry_key = "loop/index.js";
})(globalThis.require);"#;
    let (name, source) = (CString::new("loop").unwrap(), CString::new(bundle).unwrap());
    assert_eq!(thaw_tjs_register(name.as_ptr(), source.as_ptr()), 1);
    let marker = typed_call("\u{4}loop::later", "[]").expect("pending marker");
    let id: i64 = marker
        .strip_prefix(r#"{"__thaw_tjs_pending__":"#)
        .and_then(|rest| rest.strip_suffix('}'))
        .expect("marker shape")
        .parse()
        .expect("handle id");
    SETTLED.with(|s| s.borrow_mut().clear());
    thaw_tjs_watch_promise(id, std::ptr::null_mut(), record_settle);
    // a timer resolves the promise during the loop, after the last call: only the loop can settle the watch
    typed_call("loop::arm", "[7]").expect("arm");
    thaw_tjs_run_event_loop();
    assert_eq!(
        SETTLED.with(|s| s.borrow().clone()),
        vec![(Some("7".to_string()), None)]
    );
}

thread_local! {
    /// Set once `chain_settle` has issued its follow-up watched promise.
    static CHAINED: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// Records like `record_settle`, and on the first settle starts a second pending promise, arms its timer
/// and watches it, as compiled code does when a continuation awaits again.
extern "C" fn chain_settle(
    context: *mut std::ffi::c_void,
    json: *const std::ffi::c_char,
    error: *const std::ffi::c_char,
) {
    use crate::host::thaw_tjs_watch_promise;
    record_settle(context, json, error);
    if CHAINED.with(|c| c.replace(true)) {
        return;
    }
    let marker = typed_call("\u{4}loop2::later", "[]").expect("second pending marker");
    let id: i64 = marker
        .strip_prefix(r#"{"__thaw_tjs_pending__":"#)
        .and_then(|rest| rest.strip_suffix('}'))
        .expect("marker shape")
        .parse()
        .expect("handle id");
    typed_call("loop2::arm", "[8]").expect("second arm");
    thaw_tjs_watch_promise(id, std::ptr::null_mut(), record_settle);
}

#[test]
fn watch_registered_by_a_settle_callback_settles_in_the_same_event_loop() {
    use crate::host::{thaw_tjs_register, thaw_tjs_run_event_loop, thaw_tjs_watch_promise};
    use std::ffi::CString;
    let bundle = r#"module.exports = (function(require){
var __thaw_bundle_factories = { "loop2/index.js": function(module, exports, require) {
  exports.later = function () { return new Promise(function (r) { globalThis.waiters = (globalThis.waiters || []).concat([r]); }); };
  exports.arm = function (v) { setTimeout(function () { globalThis.waiters.shift()(v); }, 0); };
}, };
var __thaw_bundle_require_maps = { "loop2/index.js": {}, };
var __thaw_bundle_entry_key = "loop2/index.js";
})(globalThis.require);"#;
    let (name, source) = (
        CString::new("loop2").unwrap(),
        CString::new(bundle).unwrap(),
    );
    assert_eq!(thaw_tjs_register(name.as_ptr(), source.as_ptr()), 1);
    let marker = typed_call("\u{4}loop2::later", "[]").expect("pending marker");
    let id: i64 = marker
        .strip_prefix(r#"{"__thaw_tjs_pending__":"#)
        .and_then(|rest| rest.strip_suffix('}'))
        .expect("marker shape")
        .parse()
        .expect("handle id");
    SETTLED.with(|s| s.borrow_mut().clear());
    CHAINED.with(|c| c.set(false));
    thaw_tjs_watch_promise(id, std::ptr::null_mut(), chain_settle);
    typed_call("loop2::arm", "[1]").expect("arm");
    // the first settle registers a second watch from inside the pump; the loop must keep pumping until both settle
    thaw_tjs_run_event_loop();
    assert_eq!(
        SETTLED.with(|s| s.borrow().clone()),
        vec![(Some("1".to_string()), None), (Some("8".to_string()), None)]
    );
}

// ----- compiled callbacks (`thaw_tjs_register_callback`) -----

/// A stand-in for a generated `(context, args_json) -> result_json` adapter: sums the numbers.
unsafe extern "C" fn sum_adapter(
    _context: *const std::ffi::c_void,
    args: *const std::ffi::c_char,
) -> *mut std::ffi::c_char {
    let text = unsafe { std::ffi::CStr::from_ptr(args) }.to_str().unwrap();
    let crate::host::Native::Array(items) = crate::host::Native::from_json(text).unwrap() else {
        panic!("arguments are a JSON array")
    };
    let total: f64 = items
        .iter()
        .map(|n| {
            if let crate::host::Native::Number(x) = n {
                *x
            } else {
                0.0
            }
        })
        .sum();
    thaw_arena::owned_string(crate::number_to_string(total))
}

/// Reports a thrown error the way generated adapters do (`\u{2}` + `\u{1}Name\u{1}message`).
unsafe extern "C" fn throwing_adapter(
    _context: *const std::ffi::c_void,
    _args: *const std::ffi::c_char,
) -> *mut std::ffi::c_char {
    thaw_arena::owned_string("\u{2}\u{1}RangeError\u{1}from native")
}

/// Echoes whether the first argument was `undefined` (the compiled side's marker).
unsafe extern "C" fn undefined_probe_adapter(
    _context: *const std::ffi::c_void,
    args: *const std::ffi::c_char,
) -> *mut std::ffi::c_char {
    let text = unsafe { std::ffi::CStr::from_ptr(args) }.to_str().unwrap();
    thaw_arena::owned_string(if text.contains("$__thaw_napi_undefined$") {
        "true"
    } else {
        "false"
    })
}

const CALLBACK_BUNDLE: &str = r#"module.exports = (function(require){
var __thaw_bundle_factories = {
"p/index.js": function(module, exports, require) {
  exports.apply = function (f, x) { return f(x, 1, undefined) * 2; };
  exports.try = function (f) { try { return f(); } catch (e) { return e.name + ':' + e.message; } };
  exports.mark = function (f) { return f(undefined); };
  exports.same = function (f) { return f === f; };
},
};
var __thaw_bundle_require_maps = { "p/index.js": {}, };
var __thaw_bundle_entry_key = "p/index.js";
})(globalThis.require);"#;

/// What compiled code gets for an error string through `thaw_tjs_frame_error`.
fn frame_text(display: &str) -> String {
    use std::ffi::{CStr, CString};
    let input = thaw_arena::owned_string(CString::new(display).unwrap().as_bytes());
    let framed = unsafe { crate::host::thaw_tjs_frame_error(input) };
    // SAFETY: `framed` was just returned by `thaw_tjs_frame_error` and is freed exactly once.
    unsafe {
        let text = CStr::from_ptr(framed).to_str().unwrap().to_string();
        crate::host::thaw_tjs_free(framed);
        text
    }
}

fn callback_marker(id: i64) -> crate::host::Native {
    crate::host::Native::Object(vec![(
        "__thaw_tjs_cb__".into(),
        crate::host::Native::Number(id as f64),
    )])
}

#[test]
fn compiled_callbacks_are_callable_from_package_code() {
    use crate::host::{thaw_tjs_register_callback, HostError, Native, Package};
    let sum = thaw_tjs_register_callback(sum_adapter as *const _, std::ptr::null(), 3);
    let throwing = thaw_tjs_register_callback(throwing_adapter as *const _, std::ptr::null(), 0);
    let probe =
        thaw_tjs_register_callback(undefined_probe_adapter as *const _, std::ptr::null(), 1);
    // the same closure registers once: stable function identity
    assert_eq!(
        sum,
        thaw_tjs_register_callback(sum_adapter as *const _, std::ptr::null(), 3)
    );
    let mut p = Package::load(CALLBACK_BUNDLE).expect("loads");
    // f(x, 1, undefined): `undefined` arrives as the marker object (0 in the sum); the package doubles the result
    assert_eq!(
        p.call("apply", &[callback_marker(sum), Native::Number(20.0)])
            .ok(),
        Some(Native::Number(42.0))
    );
    // a native throw becomes a catchable JS error with its name and message
    assert_eq!(
        p.call("try", &[callback_marker(throwing)]).ok(),
        Some(Native::Str("RangeError:from native".into()))
    );
    // `undefined` reaches the compiled side as its marker; the marker comes back as `undefined`
    assert_eq!(
        p.call("mark", &[callback_marker(probe)]).ok(),
        Some(Native::Bool(true))
    );
    assert_eq!(
        p.call("same", &[callback_marker(sum)]).ok(),
        Some(Native::Bool(true))
    );
    // the compiled side's `undefined` marker as an argument is `undefined` for the package
    let absent = Native::Object(vec![("$__thaw_napi_undefined$".into(), Native::Bool(true))]);
    assert_eq!(
        p.call("apply", &[callback_marker(sum), absent]).ok(),
        Some(Native::Number(2.0))
    );
    // an uncaught native throw surfaces as a framed error for the caller
    match p.call("apply", &[callback_marker(throwing), Native::Number(1.0)]) {
        Err(HostError::Thrown(display)) => {
            assert_eq!(display, "RangeError: from native");
            assert_eq!(frame_text(&display), "\u{1}RangeError\u{1}from native");
        }
        other => panic!("{other:?}"),
    }
}

#[test]
fn compiled_callbacks_nested_in_objects_and_arrays_decode_to_callables() {
    use crate::host::{thaw_tjs_register_callback, Native, Package};
    let sum = thaw_tjs_register_callback(sum_adapter as *const _, std::ptr::null(), 3);
    let bundle = r#"module.exports = (function(require){
var __thaw_bundle_factories = {
"o/index.js": function(module, exports, require) {
  exports.obj = function (o) { return typeof o.init === 'function' ? o.init(20, 1, undefined) * 2 : -1; };
  exports.arr = function (a) { return typeof a[0].cb === 'function' ? a[0].cb(20, 1, undefined) * 2 : -1; };
},
};
var __thaw_bundle_require_maps = { "o/index.js": {}, };
var __thaw_bundle_entry_key = "o/index.js";
})(globalThis.require);"#;
    let mut p = Package::load(bundle).expect("loads");
    // `{init: marker, n: 1}`: the marker field decodes to a callable next to a plain value
    let object = Native::Object(vec![
        ("init".to_string(), callback_marker(sum)),
        ("n".to_string(), Native::Number(1.0)),
    ]);
    assert_eq!(p.call("obj", &[object]).ok(), Some(Native::Number(42.0)));
    // the same marker one level down, inside an array of objects
    let array = Native::Array(vec![Native::Object(vec![(
        "cb".to_string(),
        callback_marker(sum),
    )])]);
    assert_eq!(p.call("arr", &[array]).ok(), Some(Native::Number(42.0)));
}

#[test]
fn compiled_callback_invoked_from_an_async_function_runs_on_its_coroutine_thread() {
    use crate::host::{thaw_tjs_register_callback, to_value};
    let sum = thaw_tjs_register_callback(sum_adapter as *const _, std::ptr::null(), 3);
    let mut it = crate::Interp::new();
    let cb = to_value(&mut it, &callback_marker(sum));
    // An async body runs on its own coroutine thread up to the first await, so the callback is
    // looked up and dispatched there, not on the thread that registered it.
    let f = it
        .eval_function("(async function (cb) { console.log('sum=' + cb(20, 1, 2)); })")
        .expect("compiles");
    assert!(it.call(&f, &Value::Undefined, &[cb]).is_ok());
    assert_eq!(it.out, vec!["sum=23".to_string()]);
}

/// The compiled prologue's stack check (`sp < slot` is an overflow), registered as the process limit.
static STACK_PROBE_SLOT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(u64::MAX);

/// Reports `true` when the calling stack is above the registered limit, else the `RangeError` a
/// compiled function prologue would throw.
unsafe extern "C" fn stack_probe_adapter(
    _context: *const std::ffi::c_void,
    _args: *const std::ffi::c_char,
) -> *mut std::ffi::c_char {
    let marker = 0u8;
    let sp = std::hint::black_box(&marker) as *const u8 as u64;
    if sp < STACK_PROBE_SLOT.load(std::sync::atomic::Ordering::Acquire) {
        thaw_arena::owned_string("\u{2}\u{1}RangeError\u{1}Maximum call stack size exceeded")
    } else {
        thaw_arena::owned_string("true")
    }
}

#[test]
fn compiled_listener_on_a_coroutine_thread_gets_that_threads_stack_limit() {
    use crate::host::{thaw_tjs_register_callback, to_value};
    thaw_arena::stack_guard::thaw_stack_guard_register(STACK_PROBE_SLOT.as_ptr());
    let probe = thaw_tjs_register_callback(stack_probe_adapter as *const _, std::ptr::null(), 0);
    let mut it = crate::Interp::new();
    let cb = to_value(&mut it, &callback_marker(probe));
    // Shaped like `Readable.from`: an async function driving an async generator, so the callback
    // runs on a coroutine thread whose stack lies outside the registered process limit.
    let f = it
        .eval_function(
            "(async function (cb) { async function* gen() { yield 'done'; } \
             for await (const v of gen()) { try { cb(v); console.log('ok'); } \
             catch (e) { console.log(e.name + ':' + e.message); } } })",
        )
        .expect("compiles");
    assert!(it.call(&f, &Value::Undefined, &[cb]).is_ok());
    it.run_event_loop().ok().unwrap();
    assert_eq!(it.out, vec!["ok".to_string()]);
}

const CO_EXPORTS: &str = r#"module.exports = (function(require){
var __thaw_bundle_factories = {
"p/index.js": function(module, exports, require) {
  exports.val = 5;
  exports.run = async function (cb) { return cb(); };
},
};
var __thaw_bundle_require_maps = { "p/index.js": {}, };
var __thaw_bundle_entry_key = "p/index.js";
})(globalThis.require);"#;

static CO_PROBE: std::sync::Mutex<Option<Result<String, String>>> = std::sync::Mutex::new(None);

/// A callback that compiled code makes from an async body, so it runs on that body's coroutine thread.
unsafe extern "C" fn co_probe_adapter(
    _context: *const std::ffi::c_void,
    _args: *const std::ffi::c_char,
) -> *mut std::ffi::c_char {
    *CO_PROBE.lock().unwrap() = Some(class_call("$value$co::val$arity0", "[]", 0, false));
    thaw_arena::owned_string("null")
}

#[test]
fn class_ops_from_a_callback_on_a_coroutine_thread_see_the_host_packages() {
    use crate::host::{thaw_tjs_register, thaw_tjs_register_callback};
    use std::ffi::CString;
    let bundle = CString::new(CO_EXPORTS).unwrap();
    assert_eq!(thaw_tjs_register(c"co".as_ptr(), bundle.as_ptr()), 1);
    let probe = thaw_tjs_register_callback(co_probe_adapter as *const _, std::ptr::null(), 0);
    let args = format!("[{{\"__thaw_tjs_cb__\":{probe}}}]");
    assert_eq!(typed_call("co::run", &args), Ok("null".into()));
    assert_eq!(CO_PROBE.lock().unwrap().take(), Some(Ok("5".into())));
}

/// A string built in an async body lives in that body's coroutine-thread arena. It is read back
/// on the host after the coroutine thread has exited, so it must survive the thread.
#[test]
fn async_body_string_result_survives_its_coroutine_thread_exit() {
    let mut it = crate::Interp::new();
    let src = "const out = [];
        async function f() { await null; out.push('a' + 'b'); }
        f().then(() => console.log(out.join(',')));
        async function g() { await null; return 'a' + 'b'; }
        g().then(v => console.log(v));";
    assert!(it.run_main(src).is_ok());
    assert_eq!(it.out, ["ab", "ab"]);
}

#[test]
fn thrown_errors_are_framed_with_name_message_code_and_properties() {
    use crate::host::{HostError, Package};
    let bundle = MINI.replace(
        "exports.VERSION = '1.0';",
        "exports.fail = function () { var e = new TypeError('bad'); e.code = 'E_BAD'; e.status = 400; throw e; };\nexports.fail2 = function () { throw 'plain'; };",
    );
    let mut p = Package::load(&bundle).expect("loads");
    match p.call("fail", &[]) {
        Err(HostError::Thrown(display)) => {
            assert_eq!(display, "TypeError: bad");
            assert_eq!(
                frame_text(&display),
                "\u{1}TypeError\u{1}bad\u{3}E_BAD\u{5}{\"code\":\"E_BAD\",\"status\":400}"
            );
        }
        other => panic!("{other:?}"),
    }
    match p.call("fail2", &[]) {
        Err(HostError::Thrown(m)) => assert_eq!(m, "plain"),
        other => panic!("{other:?}"),
    }
}

#[test]
fn a_thrown_errors_own_to_string_is_not_run_when_the_host_reports_it() {
    use crate::host::{HostError, Package};
    let bundle = MINI.replace(
        "exports.VERSION = '1.0';",
        "exports.fail = function () { globalThis.__toStringCalls = 0; var e = new Error('m'); e.toString = function () { globalThis.__toStringCalls++; return 'wrong'; }; throw e; };\nexports.calls = function () { return globalThis.__toStringCalls; };",
    );
    let mut p = Package::load(&bundle).expect("loads");
    match p.call("fail", &[]) {
        Err(HostError::Thrown(display)) => assert_eq!(display, "Error: m"),
        other => panic!("{other:?}"),
    }
    assert!(matches!(p.call("calls", &[]), Ok(crate::host::Native::Number(n)) if n == 0.0));
}

#[test]
fn reporting_a_thrown_error_reads_its_message_once_and_keeps_a_getter_failure() {
    use crate::host::{HostError, Package};
    let bundle = MINI.replace(
        "exports.VERSION = '1.0';",
        "exports.ok = function () { globalThis.__reads = 0; var e = new Error('x'); Object.defineProperty(e, 'message', { get() { globalThis.__reads++; return 'm'; } }); throw e; };\nexports.bad = function () { globalThis.__reads = 0; var e = new Error('x'); Object.defineProperty(e, 'message', { get() { globalThis.__reads++; throw new RangeError('getter failed'); } }); throw e; };\nexports.trap = function () { throw new Proxy(new Error('hidden'), { getPrototypeOf() { throw new TypeError('trap failed'); } }); };\nexports.reads = function () { return globalThis.__reads; };",
    );
    let mut p = Package::load(&bundle).expect("loads");
    assert!(matches!(p.call("ok", &[]), Err(HostError::Thrown(d)) if d == "Error: m"));
    assert!(matches!(p.call("reads", &[]), Ok(crate::host::Native::Number(n)) if n == 1.0));
    // a failing getter is not read again for the display text; the report says so without running it
    assert!(matches!(p.call("bad", &[]), Err(HostError::Thrown(d)) if d == "Error"));
    assert!(matches!(p.call("reads", &[]), Ok(crate::host::Native::Number(n)) if n == 1.0));
    assert!(matches!(p.call("trap", &[]), Err(HostError::Thrown(d)) if d == "Error"));
}

#[test]
fn a_proxy_array_nested_in_a_result_is_read_through_its_traps() {
    use crate::host::{HostError, Native, Package};
    let bundle = MINI.replace(
        "exports.VERSION = '1.0';",
        "exports.plain = function () { return { data: new Proxy([1, 2], {}) }; };\nexports.bad = function () { return { data: new Proxy([1, 2], { get(t, k, r) { if (k === 'length') throw new Error('length failed'); return Reflect.get(t, k, r); } }) }; };",
    );
    let mut p = Package::load(&bundle).expect("loads");
    match p.call("plain", &[]) {
        Ok(Native::Object(fields)) => {
            assert!(matches!(&fields[0].1, Native::Array(items) if items.len() == 2));
        }
        other => panic!("{other:?}"),
    }
    assert!(matches!(p.call("bad", &[]), Err(HostError::Thrown(d)) if d == "Error: length failed"));
}

#[test]
fn a_later_string_throw_does_not_pick_up_the_previous_errors_frame() {
    use crate::host::{HostError, Package};
    let bundle = MINI.replace(
        "exports.VERSION = '1.0';",
        "exports.failObject = function () { throw { name: 'Error', message: 'fake' }; };\nexports.failString = function () { throw 'Error: fake'; };",
    );
    let mut p = Package::load(&bundle).expect("loads");
    // the first error's frame is never taken (a typed call that keeps the original object skips `frame_error`)
    match p.call("failObject", &[]) {
        Err(HostError::Thrown(display)) => assert_eq!(display, "Error: fake"),
        other => panic!("{other:?}"),
    }
    match p.call("failString", &[]) {
        Err(HostError::Thrown(display)) => assert_eq!(frame_text(&display), "Error: fake"),
        other => panic!("{other:?}"),
    }
}

#[test]
fn vm_sub_realm_errors_are_framed_as_foreign() {
    use crate::host::{HostError, Package};
    let bundle = MINI.replace(
        "exports.VERSION = '1.0';",
        "exports.sub = function () { var id = __thaw_vm_create(); __thaw_vm_run(id, 'var e = new TypeError(\"x\"); e.code = \"C\"; throw e', 'f', 0, undefined, undefined); };\nexports.here = function () { __thaw_vm_run(-1, 'throw new TypeError(\"y\")', 'f', 0, undefined, undefined); };",
    );
    let mut p = Package::load(&bundle).expect("loads");
    match p.call("sub", &[]) {
        Err(HostError::Thrown(display)) => {
            assert_eq!(display, "TypeError: x");
            assert_eq!(
                frame_text(&display),
                "\u{1}\u{1e}TypeError\u{1f}\u{18}\u{1}x\u{3}C\u{5}{\"code\":\"C\"}"
            );
        }
        other => panic!("{other:?}"),
    }
    match p.call("here", &[]) {
        Err(HostError::Thrown(display)) => {
            assert_eq!(frame_text(&display), "\u{1}TypeError\u{1}y");
        }
        other => panic!("{other:?}"),
    }
}

#[test]
fn a_package_can_be_called_again_from_its_own_callback() {
    use crate::host::{
        thaw_tjs_call_typed_result, thaw_tjs_free, thaw_tjs_register, thaw_tjs_register_callback,
    };
    use std::ffi::{CStr, CString};
    // The callback calls `nest::inc(1)` through the C ABI while `nest::run` is still evaluating.
    unsafe extern "C" fn reenter(
        _context: *const std::ffi::c_void,
        _args: *const std::ffi::c_char,
    ) -> *mut std::ffi::c_char {
        let symbol = CString::new("nest::inc").unwrap();
        let args = CString::new("[1]").unwrap();
        let result = thaw_tjs_call_typed_result(symbol.as_ptr(), args.as_ptr());
        let text = if result.value.is_null() {
            let error = unsafe { CStr::from_ptr(result.error) }
                .to_str()
                .unwrap()
                .to_string();
            unsafe { thaw_tjs_free(result.error) };
            format!("{error:?}")
        } else {
            let value = unsafe { CStr::from_ptr(result.value) }
                .to_str()
                .unwrap()
                .to_string();
            unsafe { thaw_tjs_free(result.value) };
            value
        };
        thaw_arena::owned_string(text)
    }
    let bundle = r#"module.exports = (function(require){
var __thaw_bundle_factories = { "n/index.js": function(module, exports, require) {
  exports.inc = function (x) { return x + 1; };
  exports.run = function (f) { return f() + 10; };
}, };
var __thaw_bundle_require_maps = { "n/index.js": {}, };
var __thaw_bundle_entry_key = "n/index.js";
})(globalThis.require);"#;
    let (name, source) = (CString::new("nest").unwrap(), CString::new(bundle).unwrap());
    assert_eq!(thaw_tjs_register(name.as_ptr(), source.as_ptr()), 1);
    let id = thaw_tjs_register_callback(reenter as *const _, std::ptr::null(), 0);
    let symbol = CString::new("nest::run").unwrap();
    let args = CString::new(format!("[{{\"__thaw_tjs_cb__\":{id}}}]")).unwrap();
    let result = thaw_tjs_call_typed_result(symbol.as_ptr(), args.as_ptr());
    assert!(result.error.is_null(), "{:?}", unsafe {
        CStr::from_ptr(result.error)
    });
    let value = unsafe { CStr::from_ptr(result.value) }
        .to_str()
        .unwrap()
        .to_string();
    unsafe { thaw_tjs_free(result.value) };
    assert_eq!(value, "12");
}

#[test]
fn a_plain_object_held_by_a_handle_comes_back_as_the_same_handle() {
    use crate::host::thaw_tjs_register;
    use std::ffi::CString;
    let bundle = r#"module.exports = (function(require){
var __thaw_bundle_factories = { "h/index.js": function(module, exports, require) {
  exports.make = function () { return { a: 1 }; };
  exports.identity = function (v) { return v; };
}, };
var __thaw_bundle_require_maps = { "h/index.js": {}, };
var __thaw_bundle_entry_key = "h/index.js";
})(globalThis.require);"#;
    let (name, source) = (CString::new("held").unwrap(), CString::new(bundle).unwrap());
    assert_eq!(thaw_tjs_register(name.as_ptr(), source.as_ptr()), 1);
    // `\u{2}` asks for the result as a handle id, which compiled code then holds
    let held: u64 = typed_call("\u{2}held::make", "[]")
        .unwrap()
        .parse()
        .unwrap();
    let marker = format!("{{\"__thaw_tjs_handle__\":{held}}}");
    // the held object goes in as a live handle and comes back as that same handle
    assert_eq!(
        typed_call("held::identity", &format!("[{marker}]")).unwrap(),
        marker
    );
    // a fresh plain result that compiled code does not hold is still a copy
    assert_eq!(typed_call("held::make", "[]").unwrap(), r#"{"a":1}"#);
}

#[test]
fn a_generator_result_of_the_typed_call_stays_a_live_handle() {
    use crate::host::thaw_tjs_register;
    use std::ffi::CString;
    // a copy of a generator would be `{}`, and compiled code then calls `.next` on nothing
    let bundle = r#"module.exports = (function(require){
var __thaw_bundle_factories = { "g/index.js": function(module, exports, require) {
  exports.make = function () { return (function* () { yield 1; })(); };
  exports.make_async = function () { return (async function* () { yield 1; })(); };
  exports.step = function (g) { return g.next().value; };
  exports.kind = function (g) { return typeof g.next; };
}, };
var __thaw_bundle_require_maps = { "g/index.js": {}, };
var __thaw_bundle_entry_key = "g/index.js";
})(globalThis.require);"#;
    let (name, source) = (CString::new("gen").unwrap(), CString::new(bundle).unwrap());
    assert_eq!(thaw_tjs_register(name.as_ptr(), source.as_ptr()), 1);
    let marker = typed_call("gen::make", "[]").unwrap();
    assert!(marker.starts_with("{\"__thaw_tjs_handle__\":"), "{marker}");
    assert_eq!(
        typed_call("gen::step", &format!("[{marker}]")),
        Ok("1".into())
    );
    let marker = typed_call("gen::make_async", "[]").unwrap();
    assert!(marker.starts_with("{\"__thaw_tjs_handle__\":"), "{marker}");
    assert_eq!(
        typed_call("gen::kind", &format!("[{marker}]")),
        Ok("\"function\"".into())
    );
}

// ----- class instances as handles (`thaw_tjs_class_call`) -----

const CLASS_BUNDLE: &str = r#"module.exports = (function(require){
var __thaw_bundle_factories = {
"k/index.js": function(module, exports, require) {
  class Box {
    constructor(v) { if (v === 'bad') throw new TypeError('bad box'); this.v = v; }
    get() { return this.v; }
    add(n) { this.v += n; return this; }
    peek(other) { return other.v; }
    static later() { process.nextTick(function () { Box.ran = 'tick'; }); return Promise.resolve(1); }
    static queued() { return Box.ran || ''; }
    static of(v) { return new Box(v); }
  }
  exports.Box = Box;
},
};
var __thaw_bundle_require_maps = { "k/index.js": {}, };
var __thaw_bundle_entry_key = "k/index.js";
})(globalThis.require);"#;

fn class_call(symbol: &str, args: &str, receiver: i64, handle: bool) -> Result<String, String> {
    use std::ffi::{CStr, CString};
    let (symbol, args) = (CString::new(symbol).unwrap(), CString::new(args).unwrap());
    let result = crate::host::thaw_tjs_class_call(
        symbol.as_ptr(),
        args.as_ptr(),
        receiver,
        u8::from(handle),
    );
    // SAFETY: both strings come from `thaw_tjs_class_call` and are freed exactly once.
    unsafe {
        if result.value.is_null() {
            let error = CStr::from_ptr(result.error).to_str().unwrap().to_string();
            crate::host::thaw_tjs_free(result.error);
            Err(error)
        } else {
            let value = CStr::from_ptr(result.value).to_str().unwrap().to_string();
            crate::host::thaw_tjs_free(result.value);
            Ok(value)
        }
    }
}

#[test]
fn a_class_method_returning_a_settled_promise_runs_no_queued_tick() {
    use std::ffi::{CStr, CString};
    let (name, source) = (
        CString::new("k").unwrap(),
        CString::new(CLASS_BUNDLE).unwrap(),
    );
    assert_eq!(
        crate::host::thaw_tjs_register(name.as_ptr(), source.as_ptr()),
        1
    );
    let symbol = CString::new("$staticmethod$k::Box$later$overload0$arity0").unwrap();
    let args = CString::new("[]").unwrap();
    // flags: 8 (may answer with a pending marker) and 2 (await a Promise result)
    let result = crate::host::thaw_tjs_class_call(symbol.as_ptr(), args.as_ptr(), 0, 8 | 2);
    // SAFETY: a successful call returns a string freed exactly once.
    let value = unsafe {
        let value = CStr::from_ptr(result.value).to_str().unwrap().to_string();
        crate::host::thaw_tjs_free(result.value);
        value
    };
    assert_eq!(value, "1");
    let queued = class_call(
        "$staticmethod$k::Box$queued$overload0$arity0",
        "[]",
        0,
        false,
    );
    assert_eq!(queued, Ok("\"\"".into()));
}

#[test]
fn class_instances_live_behind_handles_and_can_be_passed_back() {
    use std::ffi::CString;
    let (name, source) = (
        CString::new("k").unwrap(),
        CString::new(CLASS_BUNDLE).unwrap(),
    );
    assert_eq!(
        crate::host::thaw_tjs_register(name.as_ptr(), source.as_ptr()),
        1
    );
    let id: i64 = class_call("$new$k::Box$arity1", "[40]", 0, true)
        .unwrap()
        .parse()
        .unwrap();
    assert!(id > 0);
    assert_eq!(
        class_call("$method$k::Box$get$overload0$arity0", "[]", id, false).unwrap(),
        "40"
    );
    // a method returning `this` leases the same handle: one live object, one id
    let same: i64 = class_call("$method$k::Box$add$overload0$arity1", "[2]", id, true)
        .unwrap()
        .parse()
        .unwrap();
    assert_eq!(same, id);
    assert_eq!(
        class_call("$method$k::Box$get$overload0$arity0", "[]", same, false).unwrap(),
        "42"
    );
    // drop the lease `add` returned: the id still holds the object for `id`
    assert_eq!(crate::host::thaw_tjs_release_handle(same), 1);
    // an instance handle passed as an argument arrives as the object itself
    let other: i64 = class_call("$staticmethod$k::Box$of$overload0$arity1", "[7]", 0, true)
        .unwrap()
        .parse()
        .unwrap();
    let marker = format!("[{{\"__thaw_tjs_handle__\":{other}}}]");
    assert_eq!(
        class_call("$method$k::Box$peek$overload0$arity1", &marker, id, false).unwrap(),
        "7"
    );
    // errors keep their name and message; an unknown handle is an error, not a crash
    let error = class_call("$new$k::Box$arity1", "[\"bad\"]", 0, true).unwrap_err();
    assert_eq!(error, "TypeError: bad box");
    assert_eq!(frame_text(&error), "\u{1}TypeError\u{1}bad box");
    assert!(class_call("$method$k::Box$get$overload0$arity0", "[]", 9999, false).is_err());
    // retain/release: the value is dropped with the last reference
    assert_eq!(crate::host::thaw_tjs_retain_handle(id), 1);
    assert_eq!(crate::host::thaw_tjs_release_handle(id), 1);
    assert_eq!(
        class_call("$method$k::Box$get$overload0$arity0", "[]", id, false).unwrap(),
        "42"
    );
    assert_eq!(crate::host::thaw_tjs_release_handle(id), 1);
    assert_eq!(crate::host::thaw_tjs_release_handle(id), 0);
}

#[test]
fn global_construct_and_call_handles() {
    use crate::host::*;
    use std::ffi::CString;
    let (name, source) = (
        CString::new("g").unwrap(),
        CString::new(
            CLASS_BUNDLE
                .replace("\"k/", "\"g/")
                .replace("k/index", "g/index"),
        )
        .unwrap(),
    );
    assert_eq!(thaw_tjs_register(name.as_ptr(), source.as_ptr()), 1);
    let q = |s: &str| CString::new(s).unwrap();
    let ctor = thaw_tjs_get_global(q("g::Box").as_ptr());
    assert!(ctor > 0);
    assert!(thaw_tjs_get_global(q("Math.max").as_ptr()) > 0);
    let args = q(r#"{"root":{"r":0},"nodes":[{"a":[{"v":5}]}]}"#);
    let made = thaw_tjs_construct_handle_graph_args_result(ctor as u64, args.as_ptr());
    assert!(made.error.is_null() && made.value > 0);
    let max = thaw_tjs_get_global(q("Math.max").as_ptr());
    let args = q(r#"{"root":{"r":0},"nodes":[{"a":[{"v":3},{"v":9}]}]}"#);
    let r = thaw_tjs_call_handle_handle_graph_args_result(max as u64, args.as_ptr(), false);
    assert!(r.error.is_null() && r.value > 0);
}

#[test]
fn with_this_call_and_event_key_handle_match_the_contract() {
    use crate::host::*;
    use std::ffi::{CStr, CString};
    let q = |s: &str| CString::new(s).unwrap();
    // `function () { return this.k + arguments[0]; }` called with the leading array element as receiver.
    let made = thaw_tjs_new_function(q(r#"["return this.k + arguments[0]"]"#).as_ptr());
    assert!(made.error.is_null() && made.value > 0);
    let args = q(r#"{"root":{"r":0},"nodes":[{"a":[{"r":1},{"v":2}]},{"o":[["k",{"v":40}]]}]}"#);
    let r = thaw_tjs_call_handle_with_this_graph_wire_result(made.value, args.as_ptr());
    assert!(r.error.is_null());
    // SAFETY: a non-null result is a NUL-terminated wire.
    let wire = unsafe { CStr::from_ptr(r.value) }.to_str().unwrap();
    assert!(wire.contains("42"), "{wire}");
    let empty = q(r#"{"root":{"r":0},"nodes":[{"a":[]}]}"#);
    assert!(
        !thaw_tjs_call_handle_with_this_graph_wire_result(made.value, empty.as_ptr())
            .error
            .is_null()
    );

    let key = thaw_tjs_event_key_handle_result(q(r#"["evt"]"#).as_ptr(), 0);
    assert!(key.error.is_null() && key.value > 0);
    // SAFETY: a NUL-terminated string owned by the handle table.
    let text = unsafe { CStr::from_ptr(thaw_tjs_handle_to_string(key.value)) }
        .to_str()
        .unwrap();
    assert_eq!(text, "evt");
    assert!(thaw_tjs_event_key_handle_result(q(r#"[null]"#).as_ptr(), 0)
        .error
        .is_null());
    assert!(!thaw_tjs_event_key_handle_result(q(r#"[1]"#).as_ptr(), 0)
        .error
        .is_null());
    assert!(!thaw_tjs_event_key_handle_result(q(r#"["s"]"#).as_ptr(), 1)
        .error
        .is_null());
}

#[test]
fn user_dynamic_code_runs_in_a_bare_realm() {
    use crate::host::*;
    use std::ffi::{CStr, CString};
    let q = |s: &str| CString::new(s).unwrap();
    let made = thaw_tjs_new_function(q(r#"["a","b","return a * b"]"#).as_ptr());
    assert!(made.error.is_null() && made.value > 0);
    let args = q(r#"{"root":{"r":0},"nodes":[{"a":[{"v":6},{"v":7}]}]}"#);
    let product = thaw_tjs_call_handle_graph_result(made.value, args.as_ptr());
    assert!(product.error.is_null());
    // SAFETY: a non-null result is a NUL-terminated wire.
    let wire = unsafe { CStr::from_ptr(product.value) }.to_str().unwrap();
    assert!(wire.contains("42"), "{wire}");
    let args = q(r#"{"root":{"r":0},"nodes":[{"a":[{"v":"1 + 2"}]}]}"#);
    let evaluated = thaw_tjs_call_graph_result(q("eval").as_ptr(), args.as_ptr());
    assert!(evaluated.error.is_null());
    // SAFETY: as above.
    let wire = unsafe { CStr::from_ptr(evaluated.value) }.to_str().unwrap();
    assert!(wire.contains('3'), "{wire}");
    let bad = thaw_tjs_new_function(q(r#"["return ("]"#).as_ptr());
    assert!(!bad.error.is_null());
}

// ----- WeakMap / WeakSet / WeakRef / FinalizationRegistry (expected text recorded from Node 22) -----

#[test]
fn weak_collections_match_node() {
    let src = std::fs::read_to_string(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/tests/differential/weak.js"
    ))
    .unwrap();
    let want = std::fs::read_to_string(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/tests/differential/weak.out"
    ))
    .unwrap();
    assert_eq!(run(&src).join("\n") + "\n", want);
    assert!(
        Interp::new().is_builtin_global("WeakMap") && Interp::new().is_builtin_global("WeakRef")
    );
}

#[test]
fn symbol_keyed_define_property_and_to_string_tag() {
    assert_eq!(
        one("const o = {}; Object.defineProperty(o, Symbol.toStringTag, { value: 'X' }); console.log(Object.prototype.toString.call(o), Object.getOwnPropertySymbols(o).length, o[Symbol.toStringTag], Object.getOwnPropertyDescriptor(o, Symbol.toStringTag).value)"),
        "[object X] 1 X X"
    );
}

#[test]
fn object_assign_and_spread_copy_enumerable_symbol_keys() {
    assert_eq!(
        one("const S = Symbol('s'); const N = Symbol('n'); const o = { [S]: 1 }; Object.defineProperty(o, N, { value: 2 }); const c = Object.assign({}, o); console.log(c[S], ({ ...o })[S], c[N], ({ ...o })[N], Object.getOwnPropertySymbols(c).length)"),
        "1 1 undefined undefined 1"
    );
}

#[test]
fn namespace_globals_carry_to_string_tag_and_inspect_as_tagged_objects() {
    assert_eq!(
        one("console.log(Object.prototype.toString.call(Math), Object.prototype.toString.call(JSON), Object.prototype.toString.call(Reflect))"),
        "[object Math] [object JSON] [object Reflect]"
    );
    assert_eq!(
        one("console.log(Math, JSON, Reflect)"),
        "Object [Math] {} Object [JSON] {} Object [Reflect] {}"
    );
    assert_eq!(one("console.log([Math])"), "[ Object [Math] {} ]");
    assert_eq!(
        one("console.log([1, 'a', [2, { b: 3 }]])"),
        "[ 1, 'a', [ 2, { b: 3 } ] ]"
    );
}

// ----- static blocks (expected text recorded from Node 22) -----

#[test]
fn static_blocks_and_the_scan_features() {
    assert_eq!(
        one("class S { static n = 1; static { S.m = S.n + 1; var t = 5; S.t = t; } } console.log(S.m, S.t)"),
        "2 5"
    );
    let with = |body: &str| MINI.replace("exports.VERSION = '1.0';", body);
    let r = crate::scan::scan_bundle(&with("class C { static { C.y = 2; } }"))
        .ok()
        .unwrap();
    assert!(r.is_clean(), "{:?}", r.blockers);
    // not implemented: the scan must say so (the evaluator would stop at load time)
    let r = crate::scan::scan_bundle(&with(
        "class C { x = 1; } exports.u = import.meta.url; exports.n = require('fs');",
    ))
    .ok()
    .unwrap();
    let names: Vec<&str> = r.blockers.keys().map(String::as_str).collect();
    assert_eq!(names, ["import.meta", "require:fs"]);
}

// ----- user iterators are pulled lazily and closed on early exit (expected text recorded from Node 22) -----

#[test]
fn user_iterators_are_pulled_lazily_and_closed_on_early_exit() {
    let src = std::fs::read_to_string(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/tests/differential/lazy_iteration.js"
    ))
    .unwrap();
    let want = std::fs::read_to_string(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/tests/differential/lazy_iteration.out"
    ))
    .unwrap();
    assert_eq!(run(&src).join("\n") + "\n", want);
}

#[test]
fn scan_accepts_generators_bigint_private_names_and_new_target() {
    let bundle = MINI.replace(
        "exports.VERSION = '1.0';",
        "class C { #p = 1n; get p() { return this.#p; } static *items() { yield new.target; } } \
         exports.V = async function* () { yield* [C.items()]; for await (const x of []) {} };",
    );
    let r = crate::scan::scan_bundle(&bundle).ok().unwrap();
    assert!(r.is_clean(), "{:?}", r.blockers);
}

#[test]
fn evaluator_runs_generators_bigint_and_private_names() {
    assert_eq!(
        one("function* g() { const x = yield 1; yield x * 2; } var it = g(); console.log(it.next().value, it.next(21).value, it.next().done)"),
        "1 42 true"
    );
    assert_eq!(
        one("console.log(2n ** 64n, typeof 1n, 7n / 2n, BigInt('0x10') + 1n)"),
        "18446744073709551616n bigint 3n 17n"
    );
    assert_eq!(
        one("class A { #x = 2; static #n = 3; get v() { return this.#x * A.#n; } static has(o) { return #x in o; } } console.log(new A().v, A.has(new A()), A.has({}))"),
        "6 true false"
    );
    assert_eq!(
        one("function F() { return new.target === F } console.log(new F() instanceof F, F())"),
        "true false"
    );
    assert_eq!(
        one("var p = new Proxy({}, { get: (t, k) => 'got ' + String(k) }); console.log(p.a)"),
        "got a"
    );
}

#[test]
fn large_maps_and_sets_agree_with_linear_semantics() {
    let src = "var m = new Map(), s = new Set();
        for (var i = 0; i < 200; i++) { m.set('k' + i, i); s.add(i % 50); m.set(i, 'n' + i); }
        m.set(NaN, 'nan'); m.set(-0, 'zero'); s.add(NaN); s.add(NaN); s.add(-0); s.add(0);
        var del = m.delete('k7'), miss = m.delete('nope');
        console.log(m.size, s.size, m.get('k8'), m.get(NaN), m.get(0), m.has('k7'), m.has(199), del, miss, s.has(NaN), s.has(49), s.has(50));
        s.delete(3); m.set('k8', 'again');
        console.log(s.has(3), s.size, m.get('k8'), [...m.keys()].slice(0, 3).join(), [...s].slice(0, 4).join());
        var o = {}, a = {}; m.set(o, 1); m.set(a, 2); m.set(1n, 'big'); m.set(1, 'num');
        console.log(m.get(o), m.get(a), m.get({}), m.get(1n), m.get(1), m.get('1'));";
    assert_eq!(
        one(src),
        "400 51 8 nan zero false true true false true true false|false 50 again k0,0,k1 0,1,2,4|1 2 undefined big num undefined"
    );
}

#[test]
fn crypto_global_fills_random_values_and_makes_uuids() {
    assert_eq!(
        one("var a = new Uint8Array(32), r = crypto.getRandomValues(a);
             var u = crypto.randomUUID(), m = globalThis.__thaw_crypto_module;
             var big = 0; try { crypto.getRandomValues(new Uint8Array(65537)); } catch (e) { big = e.name; }
             var bad = ''; try { crypto.getRandomValues(new Float64Array(1)); } catch (e) { bad = e.name; }
             console.log(r === a, a.some(function (x) { return x !== 0; }),
               /^[0-9a-f]{8}-[0-9a-f]{4}-4[0-9a-f]{3}-[89ab][0-9a-f]{3}-[0-9a-f]{12}$/.test(u),
               m.randomBytes(5).length, m.randomInt(3, 4), big, bad)"),
        "true true true 5 3 QuotaExceededError TypeMismatchError"
    );
}

#[test]
fn web_crypto_classes_are_illegal_constructors_with_node_tags() {
    // expected values from node 22: Crypto/SubtleCrypto/CryptoKey throw `Illegal constructor`
    assert_eq!(
        one("var r = [];
             for (const C of [Crypto, SubtleCrypto, CryptoKey]) {
               try { new C(); r.push('no'); } catch (e) { r.push(e.name + ':' + e.message); }
               r.push(C.name, C.length, Object.prototype.toString.call(C.prototype), typeof C);
             }
             r.push(Object.prototype.toString.call(crypto), Object.prototype.toString.call(crypto.subtle));
             r.push(crypto instanceof Crypto, crypto.subtle instanceof SubtleCrypto, crypto.subtle === crypto.subtle, crypto.subtle.constructor.name);
             console.log(r.join(' '));"),
        "TypeError:Illegal constructor Crypto 0 [object Crypto] function TypeError:Illegal constructor SubtleCrypto 0 [object SubtleCrypto] function TypeError:Illegal constructor CryptoKey 0 [object CryptoKey] function [object Crypto] [object SubtleCrypto] true true true SubtleCrypto"
    );
}

#[test]
fn web_crypto_methods_live_on_prototypes() {
    assert_eq!(
        one("console.log(Object.keys(crypto).length, Object.getOwnPropertyNames(Crypto.prototype).sort().join(','),
               crypto.getRandomValues.length, crypto.randomUUID.length,
               Object.getOwnPropertyNames(SubtleCrypto.prototype).includes('digest'), Object.keys(crypto.subtle).length);
             var d = Object.getOwnPropertyDescriptor(Crypto.prototype, 'subtle');
             console.log(typeof d.get, d.get.name);"),
        "0 constructor,getRandomValues,randomUUID,subtle 1 0 true 0|function get subtle"
    );
}

/// Run `src` on a fresh interpreter, drain the event loop, and join the console lines with `|`.
fn run_async(src: &str) -> String {
    let mut it = Interp::new();
    it.run(src).ok().unwrap();
    it.run_event_loop().ok().unwrap();
    std::mem::take(&mut it.out).join("|")
}

#[test]
fn web_crypto_operations_not_implemented_reject_not_supported() {
    // part (a): encrypt/decrypt/sign/verify/derive/wrap/unwrap are not implemented yet, so a known
    // algorithm must reject NotSupportedError (never resolve), and an unknown one reports node's text
    assert_eq!(
        run_async(
            "(async function () {
               var k = await crypto.subtle.importKey('raw', new Uint8Array(3), { name: 'HMAC', hash: 'SHA-256' }, true, ['sign']);
               var calls = [
                 () => crypto.subtle.encrypt({ name: 'AES-GCM', iv: new Uint8Array(12) }, k, new Uint8Array(1)),
                 () => crypto.subtle.decrypt({ name: 'AES-GCM', iv: new Uint8Array(12) }, k, new Uint8Array(1)),
                 () => crypto.subtle.sign('HMAC', k, new Uint8Array(1)),
                 () => crypto.subtle.verify('HMAC', k, new Uint8Array(1), new Uint8Array(1)),
                 () => crypto.subtle.deriveBits({ name: 'PBKDF2' }, k, 8),
                 () => crypto.subtle.deriveKey({ name: 'PBKDF2' }, k, { name: 'HMAC', hash: 'SHA-256' }, true, ['sign']),
                 () => crypto.subtle.wrapKey('raw', k, k, 'AES-KW'),
                 () => crypto.subtle.unwrapKey('raw', new Uint8Array(1), k, 'AES-KW', 'HMAC', true, ['sign']),
                 () => crypto.subtle.generateKey({ name: 'RSA-PSS', modulusLength: 1024, publicExponent: new Uint8Array([1, 0, 1]), hash: 'SHA-256' }, true, ['sign']),
                 () => crypto.subtle.encrypt({ name: 'Foo' }, k, new Uint8Array(1)),
                 () => crypto.subtle.sign({ name: 'Foo' }, k, new Uint8Array(1)),
                 () => crypto.subtle.deriveBits({ name: 'Foo' }, k, 8),
                 () => crypto.subtle.generateKey({ name: 'Foo' }, true, ['sign'])
               ];
               var out = [];
               for (var c of calls) {
                 try { await c(); out.push('resolved'); } catch (e) { out.push(e.name + ':' + e.message); }
               }
               console.log(out.join('|'));
             })();"
        ),
        "NotSupportedError:AES-GCM encrypt is not implemented|NotSupportedError:AES-GCM decrypt is not implemented|\
         resolved|NotSupportedError:HMAC verify is not implemented|\
         TypeError:Failed to normalize algorithm: passed algorithm can not be converted to 'Pbkdf2Params' because 'hash' is required in 'Pbkdf2Params'.|\
         TypeError:Failed to normalize algorithm: passed algorithm can not be converted to 'Pbkdf2Params' because 'hash' is required in 'Pbkdf2Params'.|\
         NotSupportedError:AES-KW wrapKey is not implemented|NotSupportedError:AES-KW unwrapKey is not implemented|\
         NotSupportedError:RSA-PSS generateKey is not implemented|NotSupportedError:Unrecognized algorithm name|\
         NotSupportedError:Unrecognized algorithm name|NotSupportedError:Unrecognized algorithm name|\
         NotSupportedError:Unrecognized algorithm name"
    );
}

#[test]
fn web_crypto_key_accessors_need_a_crypto_key_receiver() {
    assert_eq!(
        one("var r = [];
             for (const k of ['type', 'algorithm', 'extractable', 'usages']) {
               try { Object.getOwnPropertyDescriptor(CryptoKey.prototype, k).get.call({}); r.push('no'); }
               catch (e) { r.push(e.name + ':' + e.message); }
             }
             console.log(r.join(' '));"),
        "TypeError:Value of \"this\" must be of type CryptoKey TypeError:Value of \"this\" must be of type CryptoKey TypeError:Value of \"this\" must be of type CryptoKey TypeError:Value of \"this\" must be of type CryptoKey"
    );
}

#[test]
fn crypto_create_hash_matches_node() {
    assert_eq!(
        one("var m = globalThis.__thaw_crypto_module;
             console.log(m.createHash('sha1').update('a').update(Buffer.from('bc')).digest('hex'),
               m.createHash('md5').update('abc').digest('base64'),
               m.createHash('sha256').digest('hex'), m.createHash('sha1').digest().length)"),
        "a9993e364706816aba3e25717850c26c9cd0d89d kAFQmDzST7DWlj99KOF/cg== e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855 20"
    );
}

#[test]
fn buffer_concat_accepts_an_omitted_or_nan_total_and_byte_swaps() {
    assert_eq!(
        one("var a = Buffer.from('a'), b = Buffer.from('b');
             console.log(Buffer.concat([a, b]).toString(), Buffer.concat([a, b], NaN).toString(),
               Buffer.concat([a, b], 1).toString(),
               Buffer.from([0, 1, 2, 3]).swap16().toString('hex'),
               Buffer.from([0, 1, 2, 3]).swap32().toString('hex'),
               Buffer.from([0, 1, 2, 3, 4, 5, 6, 7]).swap64().toString('hex'))"),
        "ab ab a 01000302 03020100 0706050403020100"
    );
}

#[test]
fn buffer_byte_swaps_reject_partial_units() {
    assert_eq!(
        one("try { Buffer.from([1, 2, 3]).swap16(); } catch (e) { console.log(e.name, e.message); }
             try { Buffer.from([1, 2, 3, 4, 5]).swap32(); } catch (e) { console.log(e.name, e.message); }
             try { Buffer.alloc(9).swap64(); } catch (e) { console.log(e.name, e.message); }"),
        "RangeError Buffer size must be a multiple of 16-bits|RangeError Buffer size must be a multiple of 32-bits|RangeError Buffer size must be a multiple of 64-bits"
    );
}

#[test]
fn buffer_concat_accepts_items_in_the_tagged_abi_shape() {
    assert_eq!(
        one("console.log(Buffer.concat([{ type: 'Buffer', data: [97] }, { type: 'Buffer', data: [98, 99] }]).toString())"),
        "abc"
    );
}

#[test]
fn blob_and_file_basics() {
    assert_eq!(
        one("var f = new File(['ab', new Uint8Array([99])], 'x.txt', { type: 'Text/Plain' });
             console.log(f instanceof Blob, f instanceof File, f.name, f.size, f.type, new Blob([]) instanceof File,
               f.slice(1).size)"),
        "true true x.txt 3 text/plain false 2"
    );
}

#[test]
fn scan_accepts_esm_origin_calls_and_self_made_global_slots() {
    let src = "module.exports = (function(require) {
var __thaw_bundle_factories = {
\"p/index.js\": function(__thaw_esm_origin_0) { return function(module, exports, require) {
  if (typeof __thaw_esm_origin_0 !== 'undefined') __thaw_esm_origin_0.edge('./a', 1);
  var _a; (_a = globalThis).__slot ?? (_a.__slot = {});
  var tx = 1; exports.o = { tx }; exports.f = function () { return exports.o.tx(1); };
  var s = globalThis.__slot;
}; },
};
var __thaw_bundle_require_maps = { \"p/index.js\": {}, };
var __thaw_bundle_entry_key = \"p/index.js\";
})(globalThis.require);";
    let report = crate::scan::scan_bundle(src).ok().unwrap();
    assert!(report.is_clean(), "{:?}", report.blockers);
}

// ----- live-handle intrinsics (`thaw_tjs_get_property_result`, selected method calls, ...) -----

#[test]
fn handle_intrinsics_read_properties_call_methods_and_capture_graphs() {
    use crate::host::*;
    use std::ffi::{CStr, CString};
    let (name, source) = (
        CString::new("kh").unwrap(),
        CString::new(CLASS_BUNDLE).unwrap(),
    );
    assert_eq!(thaw_tjs_register(name.as_ptr(), source.as_ptr()), 1);
    let text =
        |p: *mut std::ffi::c_char| unsafe { CStr::from_ptr(p).to_str().unwrap().to_string() };
    let id: u64 = class_call("$new$kh::Box$arity1", "[40]", 0, true)
        .unwrap()
        .parse()
        .unwrap();

    // a property read is a new handle; resolving it yields the plain wire
    let key = CString::new("v").unwrap();
    let property = thaw_tjs_get_property_result(id, key.as_ptr());
    assert!(property.error.is_null());
    let resolved = thaw_tjs_resolve_handle_graph_result(property.value);
    assert_eq!(
        text(resolved.value),
        r#"{"root":{"v":40},"nodes":[],"leases":[],"napiLeases":[]}"#
    );

    // a selected method call returning `this` comes back as the receiver's own handle
    let method = thaw_tjs_get_property_result(id, CString::new("add").unwrap().as_ptr());
    let args =
        CString::new(r#"{"root":{"r":0},"nodes":[{"a":[{"v":2}]}],"leases":[],"napiLeases":[]}"#)
            .unwrap();
    let call =
        thaw_tjs_call_selected_method_graph_result(id, method.value, key.as_ptr(), args.as_ptr());
    assert!(call.error.is_null());
    assert_eq!(
        text(call.value),
        format!(r#"{{"root":{{"r":0}},"nodes":[{{"hdo":{id}}}],"leases":[{id}],"napiLeases":[]}}"#)
    );

    // an object stays a handle when captured; a missing handle reports an error
    let captured = thaw_tjs_capture_handle_graph_result(id);
    assert!(text(captured.value).contains(r#""hdo""#));
    assert!(!thaw_tjs_get_property_result(9999, key.as_ptr())
        .error
        .is_null());
    assert_eq!(thaw_tjs_exception_native_token(id), 0);
}

// Dynamic calls on a native `http.Server` pick Node's overload by method name and argument shape.
#[test]
fn native_server_overloads_are_selected_by_method_name_and_arguments() {
    use crate::host::*;
    use std::ffi::{c_char, CStr, CString};
    let q = |t: &str| CString::new(t).unwrap();
    let text = |p: *mut c_char| unsafe { CStr::from_ptr(p).to_str().unwrap().to_string() };
    let src = r#"
      function tagged(tag) { return function () { return 'ran:' + tag; }; }
      globalThis.srv = { listen: tagged('plain'), __thaw_listenWithCallback: tagged('withCallback'),
        __thaw_listenWithHostCallback: tagged('host'), close: tagged('plainClose'),
        __thaw_closeWithCallback: tagged('closeCallback'), on: tagged('plainOn'), __thaw_onError: tagged('onError') };
      globalThis.bare = { listen: tagged('plain'), close: tagged('plainClose'), on: tagged('plainOn') };
      globalThis.cbFn = function () {};
    "#;
    assert_eq!(thaw_tjs_load_script(q(src).as_ptr()), 1);
    // `items` is the argument array body; node 1 is a fresh callback handle (`{"r":1}` in the items).
    // A decoded wire releases its handle lease, so each call takes its own handle.
    let wire = |items: &str| {
        let cb = thaw_tjs_get_global(q("cbFn").as_ptr()) as u64;
        assert!(cb > 0);
        format!(r#"{{"root":{{"r":0}},"nodes":[{{"a":[{items}]}},{{"hdl":{cb}}}]}}"#)
    };
    let cases = [
        (
            "srv",
            "listen",
            r#"{"v":0},{"v":"127.0.0.1"},{"r":1}"#,
            "host",
        ),
        ("srv", "listen", r#"{"v":0},{"r":1}"#, "withCallback"),
        ("srv", "close", r#"{"r":1}"#, "closeCallback"),
        ("srv", "on", r#"{"v":"error"},{"r":1}"#, "onError"),
        // negatives: one-argument listen, a non-error event, no-arg close, and an object without the `__` fields
        ("srv", "listen", r#"{"v":0}"#, "plain"),
        ("srv", "on", r#"{"v":"data"},{"r":1}"#, "plainOn"),
        ("srv", "close", "", "plainClose"),
        (
            "bare",
            "listen",
            r#"{"v":0},{"v":"127.0.0.1"},{"r":1}"#,
            "plain",
        ),
        ("bare", "close", r#"{"r":1}"#, "plainClose"),
    ];
    for (global, name, items, tag) in cases {
        let receiver = thaw_tjs_get_global(q(global).as_ptr()) as u64;
        assert!(receiver > 0, "no global {global}");
        let method = thaw_tjs_get_property_result(receiver, q(name).as_ptr());
        assert!(method.error.is_null());
        let args = wire(items);
        let call = thaw_tjs_call_selected_method_graph_result(
            receiver,
            method.value,
            q(name).as_ptr(),
            q(&args).as_ptr(),
        );
        assert!(call.error.is_null(), "{}", text(call.error));
        let out = text(call.value);
        assert!(
            out.contains(&format!("\"ran:{tag}\"")),
            "{global}.{name}({items}) ran the wrong field: {out}"
        );
        // the call_method variant (name + property lookup) must select the same field
        let args = wire(items);
        let via_name =
            thaw_tjs_call_method_graph_result(receiver, q(name).as_ptr(), q(&args).as_ptr());
        assert!(via_name.error.is_null(), "{}", text(via_name.error));
        assert!(
            text(via_name.value).contains(&format!("\"ran:{tag}\"")),
            "{global}.{name}: {}",
            text(via_name.value)
        );
    }
}

// ----- slice 4: mixed bundles, host os/tty/fs pieces, web streams -----

#[test]
fn mixed_bundle_runs_native_modules_with_origin_reads_and_opaque_edges() {
    use crate::host::{Native, Package};
    let payload = r#"{"main":"m/u.js","modules":[{"key":"m/u.js","source":"import { origin as __thaw_esm_origin_0 } from \"__thaw_private_origin_spec/m/u.js\";\nimport \"node:os\";\nexport function shout(s) { return s.toUpperCase() + __thaw_esm_origin_0.readDefault(\"node:os\").EOL; }\nexport default 7;","imports":{"__thaw_private_origin_spec/m/u.js":"__thaw_private_origin_key/m/u.js","node:os":"__thaw_private_opaque_edge/m/u.js/0"}}],"opaqueEdges":[{"key":"__thaw_private_opaque_edge/m/u.js/0","importer":"m/u.js","specifier":"node:os","target":"node:os","factory":"node:os","asynchronous":false}]}"#;
    let mut literal = String::new();
    crate::builtins::json_quote(payload, &mut literal);
    let bundle = format!(
        r#"module.exports = (function(require) {{
var __thaw_bundle_factories = {{
"m/index.js": function(module, exports, require) {{ var u = require("./u.js"); exports.up = function (s) {{ return u.shout(s); }}; exports.seven = u.default; }},
"node:os": function(module, exports, require) {{ module.exports = {{ EOL: "!" }}; module.exports.default = module.exports; module.exports.__esModule = true; }},
"m/u.js": function() {{ throw new TypeError('Native ESM must be loaded by its registered entry'); }},
}};
var __thaw_bundle_require_maps = {{ "m/index.js": {{"./u.js": "m/u.js"}}, "node:os": {{}}, "m/u.js": {{}}, }};
var __thaw_bundle_entry_key = "m/index.js";
var __thaw_native_registered = globalThis.__thaw_register_native_bundle({literal});
}})(globalThis.require);"#
    );
    assert!(crate::scan::scan_bundle(&bundle).unwrap().is_clean());
    let mut p = Package::load(&bundle).expect("loads");
    assert_eq!(
        p.call("up", &[Native::Str("ab".into())]).unwrap(),
        Native::Str("AB!".into())
    );
    assert_eq!(p.get("seven").unwrap(), Native::Number(7.0));
}

#[test]
fn os_tty_process_and_fs_host_functions() {
    assert_eq!(
        one("var i = JSON.parse(__thaw_os_identity()); var o = JSON.parse(__thaw_os_info());
             console.log(i.platform, typeof i.userInfo.uid, o.cpus.length > 0, o.totalmem > 0, o.availableParallelism >= 1,
               JSON.parse(__thaw_os_get_priority(0)).ok, JSON.parse(__thaw_os_get_priority(-5)).code,
               __thaw_process_is_tty(-1))"),
        "linux number true true true true ESRCH false"
    );
    let dir = std::env::temp_dir().join(format!("thaw-js-sysio-{}", std::process::id()));
    let d = dir.to_string_lossy().replace('\\', "/");
    let src = format!(
        "var d = '{d}'; var f = (op, p, v, r) => JSON.parse(__thaw_fs(op, p, v || '', !!r));
         console.log(f('mkdir', d + '/a/b', '', true).ok, f('exists', d + '/a/b').exists);
         console.log(f('write', d + '/a/b/x.txt', '68690a').ok, f('read', d + '/a/b/x.txt').data);
         var s = f('stat', d + '/a/b/x.txt'); console.log(s.file, s.directory, s.length, typeof s.exact.ino);
         console.log(f('readdir', d + '/a/b', 'typed').entries.map(e => e.stat.file).join());
         var o = f('fd_open', d + '/a/b/x.txt', 'r,438'); var rd = f('fd_read_all', String(o.fd));
         console.log(rd.data, f('fd_close', String(o.fd)).ok, f('fd_close', String(o.fd)).code);
         console.log(f('read', d + '/nope').code, f('chown', d, '').code);
         console.log(f('rmdir', d, '', true).ok, f('exists', d).exists);"
    );
    assert_eq!(
        run(&src).join("|"),
        "true true|true 68690a|true false 3 string|true|68690a true EBADF|ENOENT EINVAL|true false"
    );
}

#[test]
fn web_streams_read_write_and_iterate() {
    let (out, _) = main_run(
        "var chunks = [];
         var rs = new ReadableStream({ start(c) { c.enqueue('a'); c.enqueue('b'); c.close(); } });
         (async () => {
           for await (const v of rs) chunks.push(v);
           const ws = new WritableStream({ write(v) { chunks.push(v + '!'); }, close() { chunks.push('closed'); } });
           const w = ws.getWriter(); await w.write('x'); await w.close();
           const src = new ReadableStream({ pull(c) { c.enqueue(1); c.close(); } });
           const r = src.getReader(); const first = await r.read(); const second = await r.read();
           chunks.push(first.value, first.done, second.done, src.locked);
           console.log(chunks.join());
         })();",
    );
    assert_eq!(out.join("|"), "a,b,x!,closed,1,false,true,true");
}

#[test]
fn scan_accepts_global_presence_probes_and_the_globalthis_polyfill() {
    let src = "module.exports = (function(require) {
var __thaw_bundle_factories = {
\"p/index.js\": function(module, exports, require) {
  exports.a = globalThis.Deno ? 1 : 2;
  exports.b = typeof globalThis.Bun === 'undefined';
  exports.c = globalThis.Zed && 1;
  exports.poly = function () {
    if (typeof globalThis === 'object') return;
    __magic__.globalThis = __magic__;
  };
},
};
var __thaw_bundle_require_maps = { \"p/index.js\": {}, };
var __thaw_bundle_entry_key = \"p/index.js\";
})(globalThis.require);";
    let report = crate::scan::scan_bundle(src).ok().unwrap();
    assert!(report.is_clean(), "{:?}", report.blockers);
    let called = src.replace(
        "exports.c = globalThis.Zed && 1;",
        "exports.c = Math.zzzNot();",
    );
    assert!(!crate::scan::scan_bundle(&called).unwrap().is_clean());
    // generated `with (..)` source is supported (sloppy `new Function`), no longer a blocker
    let with_code = src.replace(
        "exports.a = ",
        "exports.w = '  with (locals || {}) {'; exports.a = ",
    );
    assert!(crate::scan::scan_bundle(&with_code).unwrap().is_clean());
}

#[test]
fn sloppy_with_statement_via_new_function() {
    assert_eq!(
        one("var f = new Function('o', 'with (o) { b = a + 1; return typeof a + typeof zz + say(b) }'); \
             var o = { a: 1, b: 0, say(x) { return this === o ? 'T' + x : 'F' } }; \
             console.log(f(o), o.b)"),
        "numberundefinedT2 2"
    );
    // outer names still resolve, a local shadows nothing the object lacks
    assert_eq!(
        one("var y = 5; var f = new Function('o', 'with (o) { return a + y }'); console.log(f({ a: 1 }))"),
        "6"
    );
    // Symbol.unscopables hides a property
    assert_eq!(
        one(
            "var x = 'outer'; var o = { x: 'in', [Symbol.unscopables]: { x: true } }; \
             console.log(new Function('o', 'with (o) { return x }').call(null, o))"
        ),
        "outer"
    );
}

// ----- sloppy `with` against Node 22 (scratch-r0 probes c_*.js; expected = real Node stdout) -----

#[test]
fn with_null_or_undefined_subject_throws_type_error() {
    assert_eq!(
        one_sloppy("const out=[];const log=(...a)=>out.push(a.join(' ')); try{ with(null){} }catch(e){ log(e.constructor.name, e.message) } try{ with(undefined){} }catch(e){ log(e.constructor.name, e.message) } console.log(out.join('\\n'));"),
        "TypeError Cannot convert undefined or null to object|TypeError Cannot convert undefined or null to object"
    );
}

#[test]
fn with_primitive_subject_is_boxed() {
    assert_eq!(
        one_sloppy("with(5){ console.log(typeof toFixed, valueOf()) }"),
        "function 5"
    );
}

#[test]
fn with_delete_of_non_configurable_property_returns_false() {
    assert_eq!(
        one_sloppy("var o={}; Object.defineProperty(o,'k',{value:1,configurable:false}); with(o){ console.log(delete k); } console.log(o.k);"),
        "false|1"
    );
}

#[test]
fn with_array_subject_sees_array_prototype_methods() {
    assert_eq!(
        one_sloppy("var arr=[1,2,3]; with(arr){ console.log(typeof push, length); }"),
        "function 3"
    );
}

#[test]
fn with_proxy_without_set_trap_writes_the_target() {
    assert_eq!(
        one_sloppy("var p=new Proxy({a:1},{has(t,k){ return k==='a' }, get(t,k){ return k==='a'?7:undefined }}); with(p){ a=9; console.log(a) }"),
        "7"
    );
}

#[test]
fn with_probe_accessor() {
    assert_eq!(one_sloppy("const out=[];const log=(...a)=>out.push(a.join(' '));\nvar g={get a(){return 'G'}, set b(v){log('set b',v)}}; with(g){ log(a); b=5; }\nconsole.log(out.join('\\n'));"), "G|set b 5");
}

#[test]
fn with_probe_arguments() {
    assert_eq!(one_sloppy("const out=[];const log=(...a)=>out.push(a.join(' '));\nfunction f(){ with({}){ return arguments.length } } log(f(1,2,3));\nconsole.log(out.join('\\n'));"), "3");
}

#[test]
fn with_probe_arrunsc() {
    assert_eq!(one_sloppy("const out=[];const log=(...a)=>out.push(a.join(' '));\nvar arr=[1,2]; var keys='K'; with(arr){ log(typeof keys, length); }\nconsole.log(out.join('\\n'));"), "string 2");
}

#[test]
fn with_probe_closures() {
    assert_eq!(one_sloppy("const out=[];const log=(...a)=>out.push(a.join(' '));\nvar fns=[]; with({v:1}){ fns.push(()=>v); fns.push(function(){return v}); } log(fns.map(f=>f()).join());\nconsole.log(out.join('\\n'));"), "1,1");
}

#[test]
fn with_probe_conf() {
    assert_eq!(one_sloppy("const out=[];const log=(...a)=>out.push(a.join(' '));\nvar obj={x:1}; with(obj){ x=2; var x=3; } log(obj.x, typeof x);\nconsole.log(out.join('\\n'));"), "3 undefined");
}

#[test]
fn with_probe_evalin() {
    assert_eq!(one_sloppy("const out=[];const log=(...a)=>out.push(a.join(' '));\nvar o8={e:5}; with(o8){ log(eval('e+1')); }\nconsole.log(out.join('\\n'));"), "6");
}

#[test]
fn with_probe_exc() {
    assert_eq!(one_sloppy("const out=[];const log=(...a)=>out.push(a.join(' '));\ntry{ with({e1:1}){ throw new Error('x') } }catch(e){ log(typeof e1) }\nconsole.log(out.join('\\n'));"), "undefined");
}

#[test]
fn with_probe_fin() {
    assert_eq!(one_sloppy("const out=[];const log=(...a)=>out.push(a.join(' '));\nfunction rf(){ with({k:9}){ try{ return k }finally{ log('fin') } } } log(rf());\nconsole.log(out.join('\\n'));"), "fin|9");
}

#[test]
fn with_probe_fndecl() {
    assert_eq!(one_sloppy("const out=[];const log=(...a)=>out.push(a.join(' '));\nvar o3={f:'of'}; with(o3){ function f(){return 'fn'} } log(typeof f, o3.f);\nconsole.log(out.join('\\n'));"), "function of");
}

#[test]
fn with_probe_fnname() {
    assert_eq!(one_sloppy("const out=[];const log=(...a)=>out.push(a.join(' '));\nwith({h:1}){ var f=function(){return h}; } log(f());\nconsole.log(out.join('\\n'));"), "1");
}

#[test]
fn with_probe_frozen() {
    assert_eq!(one_sloppy("const out=[];const log=(...a)=>out.push(a.join(' '));\nvar o7=Object.freeze({r:1}); with(o7){ r=2; log(r);}\nconsole.log(out.join('\\n'));"), "1");
}

#[test]
fn with_probe_funcexpr() {
    assert_eq!(one_sloppy("const out=[];const log=(...a)=>out.push(a.join(' '));\nvar o={}; with(o){ o.v=function(){return typeof v} } log(o.v());\nconsole.log(out.join('\\n'));"), "function");
}

#[test]
fn with_probe_implicit() {
    assert_eq!(one_sloppy("const out=[];const log=(...a)=>out.push(a.join(' '));\nvar o6={}; with(o6){ q=7; } log(o6.q, typeof q, globalThis.q);\nconsole.log(out.join('\\n'));"), " number 7");
}

#[test]
fn with_probe_loopctl() {
    assert_eq!(one_sloppy("const out=[];const log=(...a)=>out.push(a.join(' '));\nfor(var i=0;i<3;i++){ with({i2:i}){ if(i2==1) continue; log('i',i2);} }\nconsole.log(out.join('\\n'));"), "i 0|i 2");
}

#[test]
fn with_probe_nested() {
    assert_eq!(one_sloppy("const out=[];const log=(...a)=>out.push(a.join(' '));\nvar a1={a:1}, b1={b:2}; with(a1) with(b1) log(a+b);\nconsole.log(out.join('\\n'));"), "3");
}

#[test]
fn with_probe_nonwritable() {
    assert_eq!(one_sloppy("const out=[];const log=(...a)=>out.push(a.join(' '));\nvar o={}; Object.defineProperty(o,'r',{value:1,writable:false}); with(o){ r=2; log(r); }\nconsole.log(out.join('\\n'));"), "1");
}

#[test]
fn with_probe_prim() {
    assert_eq!(one_sloppy("const out=[];const log=(...a)=>out.push(a.join(' '));\nwith('abc'){ log(length, toUpperCase()); }\nconsole.log(out.join('\\n'));"), "3 ABC");
}

#[test]
fn with_probe_proxyhas() {
    assert_eq!(one_sloppy("const out=[];const log=(...a)=>out.push(a.join(' '));\nvar seen=[]; var p=new Proxy({x:1},{has(t,k){seen.push(String(k));return k in t}, get(t,k){ if(k===Symbol.unscopables) return undefined; return t[k]}}); with(p){ log(x); log(typeof nope); } log(seen.join());\nconsole.log(out.join('\\n'));"), "1|undefined|log,x,x,log,nope");
}

// Known divergence from Node 22 (see crates/thaw-js/tests/differential/KNOWN_NODE_DIVERGENCES.md): V8 resolves the
// name again at the store for `p = p + 1`; the spec and test262 resolve the reference before the right-hand side, and
// GetBindingValue / SetMutableBinding each ask HasProperty again (test262 `with/*-with-proxy-env`).
#[test]
fn with_probe_proxyorder() {
    assert_eq!(one_sloppy("const out=[];const log=(...a)=>out.push(a.join(' '));\nvar order=[]; var o10=new Proxy({},{has(t,k){order.push('has:'+String(k)); return k==='p'}, get(t,k){order.push('get:'+String(k)); return 3}, set(t,k,v){order.push('set:'+String(k)+v); return true}}); with(o10){ p=p+1; } log(order.join('|'));\nconsole.log(out.join('\\n'));"), "has:p|get:Symbol(Symbol.unscopables)|has:p|get:Symbol(Symbol.unscopables)|has:p|get:p|has:p|set:p4");
}

#[test]
fn with_probe_setterproto() {
    assert_eq!(one_sloppy("const out=[];const log=(...a)=>out.push(a.join(' '));\nfunction C(){} Object.defineProperty(C.prototype,'s',{set(v){log('setter',v)},get(){return 1}}); with(new C){ s=3; }\nconsole.log(out.join('\\n'));"), "setter 3");
}

#[test]
fn with_probe_strictinner() {
    assert_eq!(one_sloppy("const out=[];const log=(...a)=>out.push(a.join(' '));\nwith({s:1}){ log((function(){'use strict'; return typeof s})()); }\nconsole.log(out.join('\\n'));"), "number");
}

#[test]
fn with_probe_tdz() {
    assert_eq!(one_sloppy("const out=[];const log=(...a)=>out.push(a.join(' '));\nwith({}){ let a=1; const b=2; class K{}; log(a,b,typeof K); }\nconsole.log(out.join('\\n'));"), "1 2 function");
}

#[test]
fn with_probe_thiscall() {
    assert_eq!(one_sloppy("const out=[];const log=(...a)=>out.push(a.join(' '));\nvar o5={m(){return this===o5}}; with(o5){ log(m()); }\nconsole.log(out.join('\\n'));"), "true");
}

#[test]
fn with_probe_typeofundecl() {
    assert_eq!(one_sloppy("const out=[];const log=(...a)=>out.push(a.join(' '));\nwith({}){ log(typeof zzz); }\nconsole.log(out.join('\\n'));"), "undefined");
}

#[test]
fn with_probe_unscacc() {
    assert_eq!(one_sloppy("const out=[];const log=(...a)=>out.push(a.join(' '));\nvar o9={w:1, get [Symbol.unscopables](){ return {w:true}}}; var w='outer'; with(o9){ log(w); }\nconsole.log(out.join('\\n'));"), "outer");
}

#[test]
fn with_probe_update() {
    assert_eq!(one_sloppy("const out=[];const log=(...a)=>out.push(a.join(' '));\nvar o4={n:1}; with(o4){ n++; n+=2; log(n); log(delete n); } log('n' in o4);\nconsole.log(out.join('\\n'));"), "4|true|false");
}

#[test]
fn with_probe_varhoist() {
    assert_eq!(one_sloppy("const out=[];const log=(...a)=>out.push(a.join(' '));\nvar o2={y:1}; with(o2){ var y=2; var z=3; } log(o2.y, typeof z, z, typeof y);\nconsole.log(out.join('\\n'));"), "2 number 3 undefined");
}

#[test]
fn dynamic_code_parse_errors_are_syntax_errors() {
    assert_eq!(
        one("try { new Function('}') } catch (e) { console.log(e instanceof SyntaxError, e.name, !!e.message) }"),
        "true SyntaxError true"
    );
    assert_eq!(
        one(
            "try { Function('a b', 'return') } catch (e) { console.log(e instanceof SyntaxError) }"
        ),
        "true"
    );
    assert_eq!(
        one("const ev = eval; try { ev('var = ;') } catch (e) { console.log(e instanceof SyntaxError, !!e.message) }"),
        "true true"
    );
    // valid dynamic code still runs
    assert_eq!(
        one("console.log(new Function('a', 'b', 'return a + b')(2, 3))"),
        "5"
    );
    // a construct the evaluator does not run stays Unsupported, not a SyntaxError
    assert_eq!(
        one("new Function('return import(\"x\")')()"),
        "unsupported: import()"
    );
}

#[test]
fn string_literal_with_text_is_not_code() {
    assert_eq!(one("console.log('with (x) {')"), "with (x) {");
}

#[test]
fn scan_accepts_method_calls_guarded_by_a_truthiness_test_of_the_same_name() {
    let src = "module.exports = (function(require) {
var __thaw_bundle_factories = {
\"p/index.js\": function(module, exports, require) {
  exports.a = function (options, date) { return options?.queryObjects ? options.queryObjects(date) : date; };
  exports.b = function (locale, parts) { if (locale.localize.preprocessor) { parts = locale.localize.preprocessor(parts); } return parts; };
},
};
var __thaw_bundle_require_maps = { \"p/index.js\": {}, };
var __thaw_bundle_entry_key = \"p/index.js\";
})(globalThis.require);";
    let report = crate::scan::scan_bundle(src).ok().unwrap();
    assert!(report.is_clean(), "{:?}", report.blockers);
    // v8 is loaded so the unguarded call is a v8 owner's method (R7); without the load it is not a finding
    let unguarded = src.replace(
        "options?.queryObjects ? options.queryObjects(date) : date",
        "(require('node:v8'), options.queryObjects(date))",
    );
    assert!(!crate::scan::scan_bundle(&unguarded).unwrap().is_clean());
}

#[test]
fn scan_accepts_negated_and_null_compared_method_probes() {
    // deepmerge, socket.io, highlight.js: the option/language key is probed with `!x.m`, never called unguarded
    let probes = [
        "exports.dm = function (options, key) { if (!options.customMerge) { return 1; } return options.customMerge(key); };",
        "exports.sk = function (req, fn) { if (!this.opts.allowRequest) return fn(); return this.opts.allowRequest(req, fn); };",
        "exports.hl = function (language) { if (!language.__emitTokens) return 0; return language.__emitTokens(1); };",
        "exports.or = function (o) { return !o.customMerge || o.customMerge(1); };",
        "exports.nl = function (o) { if (o.customMerge == null) return 0; return o.customMerge(1); };",
        "exports.ne = function (o) { return o.customMerge !== null ? o.customMerge(1) : 0; };",
        "exports.un = function (o) { if (o.customMerge === undefined) return 0; return o.customMerge(1); };",
        "exports.ty = function (o) { return typeof o.customMerge === 'function' ? o.customMerge(1) : 0; };",
    ];
    for code in probes {
        let report = crate::scan::scan_bundle(&one_module_bundle(code, ""))
            .ok()
            .unwrap();
        assert!(
            !report.blockers.contains_key("method:customMerge")
                && !report.blockers.contains_key("method:allowRequest")
                && !report.blockers.contains_key("method:__emitTokens"),
            "{code}: {:?}",
            report.blockers
        );
        assert!(report.is_clean(), "{code}: {:?}", report.blockers);
    }
    // the same Node name called without any probe is still refused (`customMerge` is not a Node name: see
    // scan_flags_method_calls_only_for_node_names_thaw_lacks)
    // (v8 is loaded: queryObjects is v8's, so the call can be on a v8 object; see the owner rule)
    let unguarded = one_module_bundle(
        "exports.a = function (o) { require('node:v8'); return o.queryObjects(1); };",
        "",
    );
    let report = crate::scan::scan_bundle(&unguarded).ok().unwrap();
    assert!(report.blockers.contains_key("method:queryObjects"));
    // a probe excuses calls of the probed name only
    let other = one_module_bundle(
        "exports.a = function (o) { require('node:v8'); if (!o.customMerge) return 0; return o.queryObjects(1); };",
        "",
    );
    let report = crate::scan::scan_bundle(&other).ok().unwrap();
    assert!(report.blockers.contains_key("method:queryObjects"));
    assert!(!report.blockers.contains_key("method:customMerge"));
}

#[test]
fn scan_refuses_unguarded_host_method_calls_the_probe_rules_do_not_excuse() {
    let refused = [
        (
            "exports.a = function (c) { return c.refCounted(); };",
            "method:refCounted",
        ),
        (
            "exports.a = function (m) { process.dlopen(m, 'x'); };",
            "method:dlopen",
        ),
        // the owner modules are loaded (publish: diagnostics_channel, execute: _http_common, queryObjects: v8)
        (
            "exports.a = function (c) { require('node:diagnostics_channel'); return c.publish('x'); };",
            "method:publish",
        ),
        (
            "exports.a = function () { require('node:_http_common'); return this.execute(); };",
            "method:execute",
        ),
        (
            "exports.a = class C extends EventEmitter { f() { require('node:v8'); return this.queryObjects(); } };",
            "method:queryObjects",
        ),
        (
            "exports.a = class C { f() { require('node:_http_common'); return function () { return this.execute(); }; } };",
            "method:execute",
        ),
    ];
    for (code, blocker) in refused {
        let report = crate::scan::scan_bundle(&one_module_bundle(code, ""))
            .ok()
            .unwrap();
        assert!(
            report.blockers.contains_key(blocker),
            "{code}: {:?}",
            report.blockers
        );
    }
}

#[test]
fn scan_flags_method_calls_only_for_node_names_thaw_lacks() {
    // R2: a method name Node 22 does not have is the package's own member or a guarded probe, never a missing feature
    for code in [
        "exports.a = function (o) { return o.customMerge(1); };",
        "exports.a = function (o) { return o.notANodeName(1); };",
    ] {
        let report = crate::scan::scan_bundle(&one_module_bundle(code, ""))
            .ok()
            .unwrap();
        assert!(report.is_clean(), "{code}: {:?}", report.blockers);
    }
    // Node names thaw lacks (or the dlopen special case) stay refused
    for (code, blocker) in [
        (
            "exports.a = function (c) { require('node:v8'); return c.queryObjects(); };",
            "method:queryObjects",
        ),
        (
            "exports.a = function (c) { return c.refCounted(); };",
            "method:refCounted",
        ),
        (
            "exports.a = function (m) { process.dlopen(m, 'x'); };",
            "method:dlopen",
        ),
        (
            "exports.a = function (c) { require('node:diagnostics_channel'); return c.publish('x'); };",
            "method:publish",
        ),
    ] {
        let report = crate::scan::scan_bundle(&one_module_bundle(code, ""))
            .ok()
            .unwrap();
        assert!(
            report.blockers.contains_key(blocker),
            "{code}: {:?}",
            report.blockers
        );
    }
}

#[test]
fn scan_drops_method_calls_no_loaded_builtin_can_have_made() {
    // R7 (owner-module reachability): a Node method is a finding only when a builtin that owns it is loaded, or
    // a global reaches it. The drizzle driver calls (libsql transaction, pg pool, mysql session) load no owner:
    // their receivers are the driver's objects, never a Node object the bundle obtained.
    let drizzle = [
        "exports.a = async function (client, q) { const tx = await client.transaction(); await tx.commit(); await tx.rollback(); };",
        "exports.a = class C { f() { return this.client.connect(); } };",
        "exports.a = function (session, q) { return session.execute(q); };",
    ];
    for code in drizzle {
        let report = crate::scan::scan_bundle(&one_module_bundle(code, ""))
            .ok()
            .unwrap();
        assert!(report.is_clean(), "{code}: {:?}", report.blockers);
    }
    // stream hands out no net.Socket: a stream-only bundle does not make `connect` a finding (the net alias closure)
    let stream_only = one_module_bundle(
        "exports.a = function (c) { require('node:stream'); return c.connect(); };",
        "",
    );
    let report = crate::scan::scan_bundle(&stream_only).ok().unwrap();
    assert!(
        !report.blockers.contains_key("method:connect"),
        "{:?}",
        report.blockers
    );
}

#[test]
fn scan_keeps_method_findings_when_an_owner_is_loaded_or_unknowable() {
    // R7 negatives: the owner is loaded (directly, through an ESM import rewrite, or through an alias that hands
    // out net.Socket), a global reaches the object (process.stdin), or the bundle loads something dynamically.
    for (code, blocker) in [
        (
            "exports.a = function () { const net = require('node:net'); return net.connect(80); };",
            "method:connect",
        ),
        (
            "exports.a = function () { return require('node:zlib').createZstdDecompress(); };",
            "method:createZstdDecompress",
        ),
        // (`util.types.isSharedArrayBuffer` was in this list until the engine implemented it, #881: a name the engine
        // implements is not a finding even when its owner module is loaded)
        (
            "exports.a = function (m) { process.dlopen(m, 'x'); };",
            "method:dlopen",
        ),
        (
            "exports.a = function (x, a) { require(x); return a.commit(); };",
            "method:commit",
        ),
        (
            "exports.a = function (c) { require('node:http'); return c.connect(); };",
            "method:connect",
        ),
        (
            "exports.a = function (c) { require('node:tls'); return c.connect(); };",
            "method:connect",
        ),
        (
            "exports.a = function (c) { var s = process.stdin; return c.connect(s); };",
            "method:connect",
        ),
        (
            "var __thaw_esm_import_0 = __thaw_require('node:net'); exports.a = function (c) { return __thaw_esm_import_0.connect(c); };",
            "method:connect",
        ),
    ] {
        let report = crate::scan::scan_bundle(&one_module_bundle(code, ""))
            .ok()
            .unwrap();
        assert!(
            report.blockers.contains_key(blocker),
            "{code}: {:?}",
            report.blockers
        );
    }
}

#[test]
fn scan_reads_node_members_and_globals_only_where_node_has_them() {
    // R4/R5: a member or global that Node 22 does not have (a browser probe, a host or package global) is no
    // blocker: it is undefined on Node too, so the same read behaves the same on thaw-js
    for body in [
        "return typeof crypto != 'undefined' && crypto && (crypto.getRandomValues || crypto.randomBytes);",
        "return (typeof Symbol === 'function' && Symbol.observable) || '@@observable';",
        "return process.noDeprecation === true;",
        "var request = requestAnimationFrame; return request;",
        "return Character.x;",
        "return navigator.product;",
        "return typeof window !== 'undefined' ? window : 0;",
        "return process.zzzNotAMember;",
        "return Zed;",
    ] {
        let code = format!("exports.a = function () {{ {body} }};");
        let report = crate::scan::scan_bundle(&one_module_bundle(&code, "")).ok().unwrap();
        assert!(report.is_clean(), "{body}: {:?}", report.blockers);
    }
    // a free name refused on every feature set: a host-internal (`__`) global stays a blocker though Node does not
    // define it. No Node 22 global is missing from every build (`Intl` exists with the `intl` feature), so none is used
    let file = one_module_bundle("exports.a = function () { return __thaw_probe; };", "");
    let report = crate::scan::scan_bundle(&file).ok().unwrap();
    assert!(
        report.blockers.contains_key("global:__thaw_probe"),
        "{:?}",
        report.blockers
    );
    // a root the Node data does not model (Math) keeps the old flag: the data cannot say Node lacks the member
    let math = one_module_bundle(
        "exports.a = function () { return Math.zzzNotAMember; };",
        "",
    );
    let report = crate::scan::scan_bundle(&math).ok().unwrap();
    assert!(
        report.blockers.contains_key("builtin:Math.zzzNotAMember"),
        "{:?}",
        report.blockers
    );
}

#[test]
fn scan_keeps_double_underscore_globals_flagged_while_node_lacked_members_stay_clean() {
    // carve-out of R4/R5: a `__`-prefixed name is a host-internal or loader convention (the `__thaw_*` natives, the
    // webpack probe), not a Node-API name, so the "Node lacks it" relaxation does not apply: it stays flagged as before
    for (code, blocker) in [
        (
            "exports.a = function () { return globalThis.__thaw_register_native_bundle(1); };",
            "builtin:globalThis.__thaw_register_native_bundle",
        ),
        (
            "exports.a = function () { return __thaw_anything; };",
            "global:__thaw_anything",
        ),
        (
            "exports.a = function () { return __non_webpack_require__; };",
            "global:__non_webpack_require__",
        ),
    ] {
        let report = crate::scan::scan_bundle(&one_module_bundle(code, ""))
            .ok()
            .unwrap();
        assert!(
            report.blockers.contains_key(blocker),
            "{code}: {:?}",
            report.blockers
        );
    }
    // a non-`__` member Node lacks is still no blocker
    let report = crate::scan::scan_bundle(&one_module_bundle(
        "exports.a = function () { return process.noDeprecation === true; };",
        "",
    ))
    .ok()
    .unwrap();
    assert!(report.is_clean(), "{:?}", report.blockers);
}

#[test]
fn scan_treats_global_as_globalthis_for_members() {
    // `global === globalThis` on Node and on thaw-js: `global.X` is judged exactly like `globalThis.X` (R4)
    for code in [
        "exports.a = function () { return global.TESTING_WINDOWS; };",
        "exports.a = function () { return typeof global.Y === 'function'; };",
        "exports.a = function () { global.Z = 1; return global.Z; };",
    ] {
        let report = crate::scan::scan_bundle(&one_module_bundle(code, ""))
            .ok()
            .unwrap();
        assert!(report.is_clean(), "{code}: {:?}", report.blockers);
    }
    // the `__`-prefixed carve-out applies through `global` too
    let report = crate::scan::scan_bundle(&one_module_bundle(
        "exports.a = function () { return global.__thaw_x; };",
        "",
    ))
    .ok()
    .unwrap();
    assert!(
        report.blockers.contains_key("builtin:global.__thaw_x"),
        "{:?}",
        report.blockers
    );
}

#[test]
fn scan_does_not_flag_this_calls_inside_a_class_without_extends() {
    // drizzle QueryPromise: `execute` is an abstract method implemented by subclasses in other modules
    let abstract_base = one_module_bundle(
        "exports.q = class QueryPromise { then(a, b) { return this.execute().then(a, b); } };",
        "",
    );
    let report = crate::scan::scan_bundle(&abstract_base).ok().unwrap();
    assert!(
        !report.blockers.contains_key("method:execute"),
        "{:?}",
        report.blockers
    );
    assert!(report.is_clean(), "{:?}", report.blockers);
    // a class that extends something may inherit a host method: still flagged
    // (_http_common is loaded: execute's owner, see the owner rule)
    let extends = one_module_bundle(
        "exports.q = class Q extends Base { then(a, b) { require('node:_http_common'); return this.execute().then(a, b); } };",
        "",
    );
    let report = crate::scan::scan_bundle(&extends).ok().unwrap();
    assert!(
        report.blockers.contains_key("method:execute"),
        "{:?}",
        report.blockers
    );
}

/// One-module registry bundle `p/index.js` whose body is `code` and whose require map is `map` (JSON object body).
fn one_module_bundle(code: &str, map: &str) -> String {
    r#"module.exports = (function(require) {
var __thaw_bundle_factories = {
"p/index.js": function(module, exports, require, requireAsync, __filename, __dirname, __thaw_require) {
CODE
},
};
var __thaw_bundle_require_maps = { "p/index.js": {MAP}, };
var __thaw_bundle_entry_key = "p/index.js";
})(globalThis.require);"#
        .replace("CODE", code)
        .replace("MAP", map)
}

#[test]
fn scan_ignores_statically_dead_and_operands_but_not_live_ones() {
    // esbuild's cjs-lexer annotation: `0 && (module.exports = { __thaw_probe })` never runs. `__thaw_probe` is a host-internal
    // name, refused on every feature set (a non-Node name would be no finding, R5)
    let dead = one_module_bundle(
        "0 && (module.exports = { __thaw_probe });
         exports.a = false && __thaw_probe;
         exports.b = null && __thaw_probe;
         if (0) { exports.c = __thaw_probe; } else { exports.d = 1; }
         if (false) { exports.e = __thaw_probe; }",
        "",
    );
    let report = crate::scan::scan_bundle(&dead).ok().unwrap();
    assert!(report.is_clean(), "{:?}", report.blockers);
    // the same global read on a live path is still refused: the right operand of `&&`, a branch, an else branch.
    // (The old `x` left operand is no longer a finding: a free name Node does not define is no blocker, R5.)
    for live in [
        "exports.a = x && __thaw_probe;",
        "if (x) { exports.b = __thaw_probe; }",
        "if (1) {} else { exports.c = __thaw_probe; }",
        "if (false) {} else { exports.c = __thaw_probe; }",
    ] {
        let names: Vec<String> = crate::scan::scan_bundle(&one_module_bundle(live, ""))
            .ok()
            .unwrap()
            .blockers
            .into_keys()
            .collect();
        assert_eq!(names, ["global:__thaw_probe"], "{live}");
    }
    // `File` is a Node 22 global thaw defines (web/blob.js): reading it is no finding, as an operand or a value
    let file_ok = crate::scan::scan_bundle(&one_module_bundle(
        "exports.a = function () { return File; }; exports.b = x instanceof File;",
        "",
    ))
    .ok()
    .unwrap();
    assert!(file_ok.is_clean(), "{:?}", file_ok.blockers);
}

#[test]
fn scan_knows_exactly_the_callsite_methods_the_engine_implements() {
    // the names must match the `siteMethods` object of builtins.rs (no more, no less)
    let source = include_str!("builtins.rs");
    let start = source.find("var siteMethods = {").expect("siteMethods");
    let body = &source[start..];
    let body = &body[..body.find("};").expect("end of siteMethods")];
    let mut implemented: Vec<&str> = body
        .lines()
        .filter(|l| l.contains(": function"))
        .filter_map(|l| l.trim().split(':').next())
        .collect();
    implemented.sort_unstable();
    let mut listed: Vec<&str> = crate::scan::CALLSITE_METHODS.to_vec();
    listed.sort_unstable();
    assert_eq!(listed, implemented);
    // a program calling every one of them is clean; a name the engine does not have is still a blocker
    let calls: String = listed.iter().map(|m| format!("c.{m}();")).collect();
    let clean = one_module_bundle(&format!("exports.f = function (c) {{ {calls} }};"), "");
    assert!(crate::scan::scan_bundle(&clean).unwrap().is_clean());
    // (v8 is loaded: queryObjects's owner, see the owner rule)
    let unknown = one_module_bundle(
        "exports.f = function (c) { require('node:v8'); return c.queryObjects(); };",
        "",
    );
    assert!(!crate::scan::scan_bundle(&unknown).unwrap().is_clean());
}

#[test]
fn scan_tolerates_optional_requires_guarded_by_a_handling_try() {
    // ws: `try { const b = require('bufferutil') } catch (e) {}` (a missing optional package)
    let guarded = one_module_bundle(
        "try { const b = require('bufferutil'); exports.b = b; } catch (e) { /* optional */ }
         try { exports.u = require('utf-8-validate'); } catch (e) {}",
        "",
    );
    assert!(crate::scan::scan_bundle(&guarded).unwrap().is_clean());
    // any spec the bundle does not map is clean, guarded or not: rethrowing, function-deferred (pg's lazy
    // `get native()`), finally-only, and a package-relative file the package does not ship (@node-rs/crc32)
    let unmapped = [
        "const b = require('bufferutil');",
        "try { require('bufferutil'); } catch (e) { throw e; }",
        "exports.f = function () { return require('pg-native'); };",
        "try { require('bufferutil'); } finally {}",
        "try { exports.w = require('./crc32.wasi.cjs'); } catch (err) { exports.c = err; }",
        // a bare computed spec is classified (the express `require(mod)` shape): not a blocker, and at run time a
        // spec the map does not name throws MODULE_NOT_FOUND
        "const x = 'bufferutil'; try { require(x); } catch (e) {}",
        // a join/resolve whose last argument is a string literal is a suffix spec (esbuild's install.js
        // `require(path.join(__dirname, 'package.json'))`): classified, so not a blocker
        "try { require(path.join(__dirname, 'x')); } catch (e) {}",
    ];
    for code in unmapped {
        let report = crate::scan::scan_bundle(&one_module_bundle(code, ""))
            .ok()
            .unwrap();
        assert!(report.is_clean(), "{code} should be clean");
    }
    // still refused: builtins (thaw serves them by name), native addons (dlopen is never served), and a computed
    // spec the scanner cannot classify (a join ending in `..`, a spread, no argument), guarded or not
    let refused = [
        "try { require(path.join(__dirname, '..')); } catch (e) {}",
        "try { require(...['bufferutil']); } catch (e) {}",
        "try { require('net'); } catch (e) {}",
        "try { require('node:net'); } catch (e) {}",
        "const n = require('node:nonexistentbuiltin');",
        "try { require('./addon.node'); } catch (e) {}",
        "exports.f = function () { return require('./addon.node'); };",
    ];
    for code in refused {
        let report = crate::scan::scan_bundle(&one_module_bundle(code, ""))
            .ok()
            .unwrap();
        assert!(!report.is_clean(), "{code} should be refused");
    }
    // the tolerated shape still runs: a missing module throws MODULE_NOT_FOUND inside the try, as in Node
    let program = one_module_bundle(
        "exports.probe = function () { try { require('bufferutil'); return 'loaded'; } catch (e) { return e.code; } };",
        "",
    );
    let mut p = crate::host::Package::load(&program).expect("loads");
    assert_eq!(
        p.call("probe", &[]).ok(),
        Some(crate::host::Native::Str("MODULE_NOT_FOUND".into()))
    );
}

#[test]
fn computed_require_of_a_spec_missing_from_the_map_throws_module_not_found() {
    // the scanner no longer blocks a bare computed require (express `require(mod)`); at run time a spec the factory's
    // map does not name throws MODULE_NOT_FOUND as on Node, and the program catches it and goes on
    let program = one_module_bundle(
        "exports.probe = function (mod) { try { require(mod); return 'loaded'; } catch (e) { return e.code; } }; \
         exports.after = function () { return 'continues'; };",
        "",
    );
    assert!(crate::scan::scan_bundle(&program).ok().unwrap().is_clean());
    let mut p = crate::host::Package::load(&program).expect("loads");
    assert_eq!(
        p.call("probe", &[crate::host::Native::Str("./nope".into())])
            .ok(),
        Some(crate::host::Native::Str("MODULE_NOT_FOUND".into()))
    );
    assert_eq!(
        p.call("after", &[]).ok(),
        Some(crate::host::Native::Str("continues".into()))
    );
}

#[test]
fn scan_serves_an_unmapped_require_of_a_served_peer_by_exact_name_only() {
    // a peer the build compiles in as thaw-js is resolved by the runtime (host.rs `peer_exports`): an exact unmapped
    // require of it is no blocker. A subpath of it and a dynamic require stay as they were; an installed package
    // that is not served stays a blocker
    use std::collections::{BTreeSet, HashSet};
    let none = HashSet::new();
    let installed: HashSet<String> = ["pgx".to_string()].into();
    let served: HashSet<String> = ["pgx".to_string()].into();
    let scan = |code: &str, installed: &HashSet<String>, served: &HashSet<String>| {
        let ctx = crate::scan::ScanContext {
            known_methods: &none,
            installed_packages: installed,
            served_peers: served,
        };
        crate::scan::scan_bundle_in(&one_module_bundle(code, ""), &ctx).unwrap()
    };
    let lazy = "exports.f = function () { return require('pgx'); };";
    assert!(scan(lazy, &installed, &none)
        .blockers
        .contains_key("require:pgx"));
    assert!(scan(lazy, &installed, &served).is_clean());
    let sub = "exports.f = function () { return require('pgx/lib/x'); };";
    assert!(scan(sub, &installed, &served)
        .blockers
        .contains_key("require:pgx/lib/x"));
    let dynamic = "exports.f = function (n) { return require(n); };";
    let keys = |r: crate::scan::Report| r.blockers.into_keys().collect::<Vec<_>>();
    assert_eq!(
        keys(scan(dynamic, &installed, &served)),
        keys(scan(dynamic, &installed, &none))
    );
    // an installed package that is not served stays a blocker, whatever else is served
    let other = "exports.f = function () { return require('pgx2'); };";
    let installed2: HashSet<String> = ["pgx2".to_string()].into();
    assert!(scan(other, &installed2, &served)
        .blockers
        .contains_key("require:pgx2"));
    // the peers of a bundle: exact bare names it requires without mapping them
    let peers = crate::scan::unmapped_peer_requires(&one_module_bundle(
        "exports.a = require('pgx'); exports.b = require('pgx/lib/x'); exports.c = require('./rel'); exports.d = require('node:fs'); exports.e = require('@s/n');",
        "",
    ))
    .unwrap();
    assert_eq!(
        peers,
        ["@s/n", "pgx"]
            .iter()
            .map(|s| s.to_string())
            .collect::<BTreeSet<_>>()
    );
}

#[test]
fn scan_blocks_an_unmapped_require_only_of_an_installed_package() {
    use std::collections::HashSet;
    // drizzle's `drizzle-orm/neon-serverless` requires its peer `@neondatabase/serverless`: a non-blocker while the
    // peer is not installed (Node throws MODULE_NOT_FOUND too), a blocker once it is installed but unmapped
    let none = HashSet::new();
    // (scan of `code` with the installed packages `installed`; the map of the one module is empty unless given)
    let scan = |code: &str, map: &str, installed: &HashSet<String>| {
        let ctx = crate::scan::ScanContext {
            known_methods: &none,
            installed_packages: installed,
            served_peers: &none,
        };
        crate::scan::scan_bundle_in(&one_module_bundle(code, map), &ctx).unwrap()
    };
    let peer_code = "exports.n = function () { return require('@neondatabase/serverless'); };";
    assert!(scan(peer_code, "", &none).is_clean());
    let peer: HashSet<String> = ["@neondatabase/serverless".to_string()].into();
    let report = scan(peer_code, "", &peer);
    assert!(!report.is_clean());
    assert!(report
        .blockers
        .contains_key("require:@neondatabase/serverless"));
    // a mapped spec is clean whatever is installed
    let mapped = "exports.n = require('@neondatabase/serverless');";
    assert!(scan(
        mapped,
        "\"@neondatabase/serverless\": \"p/index.js\"",
        &peer
    )
    .is_clean());
    // the package an unmapped spec names is the one that counts: `name/sub` and `@scope/name/sub` belong to their
    // installed package; a package sharing only a prefix, a bare scope, a relative spec and a dotted name do not
    let installed: HashSet<String> = ["pkg", "@scope/name"]
        .iter()
        .map(|s| s.to_string())
        .collect();
    for spec in ["pkg/sub/x", "pkg", "@scope/name/deep/x", "@scope/name"] {
        let code = format!("exports.f = function () {{ return require('{spec}'); }};");
        assert!(
            !scan(&code, "", &installed).is_clean(),
            "{spec} names an installed package: blocked"
        );
    }
    for spec in [
        "pkgx/sub",
        "pkg2",
        "@scope/other",
        "@scope",
        "./pkg",
        "../pkg/sub",
        ".prisma/client/sql",
    ] {
        let code = format!("exports.f = function () {{ return require('{spec}'); }};");
        assert!(
            scan(&code, "", &installed).is_clean(),
            "{spec} names no installed package: clean"
        );
    }
    // a relative spec stays a non-blocker even when an installed package has its name
    let names_file: HashSet<String> = [".", "crc32.wasi.cjs"]
        .iter()
        .map(|s| s.to_string())
        .collect();
    let wasi = "try { exports.w = require('./crc32.wasi.cjs'); } catch (err) { exports.c = err; }";
    assert!(scan(wasi, "", &names_file).is_clean());
    // a dotted package name is a package: `.prisma/client/sql` is blocked once `.prisma` is installed
    let dotted: HashSet<String> = [".prisma".to_string()].into();
    assert!(!scan(
        "exports.g = function () { return require('.prisma/client/sql'); };",
        "",
        &dotted
    )
    .is_clean());
}

const DATES: &str = r#"module.exports = (function(require){
var __thaw_bundle_factories = {
"d/index.js": function(module, exports, require) {
  exports.iso = function (d) { return d.toISOString(); };
  exports.plus = function (d, n) { return new Date(d.getTime() + n); };
  exports.bad = function (d) { return isNaN(d.getTime()); };
  exports.nested = function () { return { at: new Date(5), n: [new Date(7)], none: new Date(NaN) }; };
},
};
var __thaw_bundle_require_maps = { "d/index.js": {}, };
var __thaw_bundle_entry_key = "d/index.js";
})(globalThis.require);"#;

#[test]
fn a_date_crosses_the_typed_abi_as_a_wire_node_both_ways() {
    use std::ffi::CString;
    let bundle = CString::new(DATES).unwrap();
    assert_eq!(
        crate::host::thaw_tjs_register(c"dt".as_ptr(), bundle.as_ptr()),
        1
    );
    let date = |ms: &str| format!("{{\"__thaw_tjs_date__\":{ms}}}");
    assert_eq!(
        typed_call("dt::iso", &format!("[{}]", date("86400000"))).unwrap(),
        "\"1970-01-02T00:00:00.000Z\""
    );
    // an Invalid Date crosses as "NaN" (or null, how compiled JSON spells NaN)
    for nan in ["\"NaN\"", "null"] {
        assert_eq!(
            typed_call("dt::bad", &format!("[{}]", date(nan))).unwrap(),
            "true"
        );
    }
    // a Date result is a live handle, unless the caller asks for the wire node (`\u{3}`)
    assert!(typed_call("dt::plus", &format!("[{},5]", date("86400000")))
        .unwrap()
        .starts_with("{\"__thaw_tjs_handle__\":"));
    assert_eq!(
        typed_call("\u{3}dt::plus", &format!("[{},5]", date("86400000"))).unwrap(),
        "{\"__thaw_tjs_date__\":86400005,\"__thaw_tjs_id__\":1}"
    );
    assert_eq!(
        typed_call("dt::nested", "[]").unwrap(),
        // each Date in the result carries its own `__thaw_tjs_id__` (first-write order)
        r#"{"at":{"__thaw_tjs_date__":5,"__thaw_tjs_id__":1},"n":[{"__thaw_tjs_date__":7,"__thaw_tjs_id__":2}],"none":{"__thaw_tjs_date__":"NaN","__thaw_tjs_id__":3}}"#
            .to_string()
    );
}

const COLLECTIONS: &str = r#"module.exports = (function(require){
var __thaw_bundle_factories = {
"c/index.js": function(module, exports, require) {
  exports.describe = function (m) { return m instanceof Map ? "map:" + m.size + ":" + m.get("a") : "?"; };
  exports.setd = function (s) { return s instanceof Set ? "set:" + s.size : "?"; };
  exports.nested = function (m) { return m instanceof Map && m.get("k") instanceof Date ? "date" : "?"; };
},
};
var __thaw_bundle_require_maps = { "c/index.js": {}, };
var __thaw_bundle_entry_key = "c/index.js";
})(globalThis.require);"#;

#[test]
fn a_map_and_set_cross_the_typed_abi_as_wire_nodes() {
    use std::ffi::CString;
    let bundle = CString::new(COLLECTIONS).unwrap();
    assert_eq!(
        crate::host::thaw_tjs_register(c"cm".as_ptr(), bundle.as_ptr()),
        1
    );
    assert_eq!(
        typed_call("cm::describe", r#"[{"__thaw_tjs_map__":[["a",1]]}]"#).unwrap(),
        "\"map:1:1\""
    );
    assert_eq!(
        typed_call("cm::setd", r#"[{"__thaw_tjs_set__":[2,3]}]"#).unwrap(),
        "\"set:2\""
    );
    // a Date value inside a Map entry is still revived as a real Date
    assert_eq!(
        typed_call(
            "cm::nested",
            r#"[{"__thaw_tjs_map__":[["k",{"__thaw_tjs_date__":5}]]}]"#
        )
        .unwrap(),
        "\"date\""
    );
}

const BIG_AND_ZERO: &str = r#"module.exports = (function(require){
var __thaw_bundle_factories = {
"bz/index.js": function(module, exports, require) {
  exports.show = function (x) { return typeof x + ":" + String(x); };
  exports.neg = function (x) { return Object.is(x, -0); };
},
};
var __thaw_bundle_require_maps = { "bz/index.js": {}, };
var __thaw_bundle_entry_key = "bz/index.js";
})(globalThis.require);"#;

const NON_FINITE: &str = r#"module.exports = (function(require){
var __thaw_bundle_factories = {
"nf/index.js": function(module, exports, require) {
  exports.kind = function (x) { return Number.isNaN(x) ? "nan" : x === Infinity ? "inf" : x === -Infinity ? "-inf" : "finite:" + x; };
  exports.opts = function (o) { return String(o.breakLength); };
},
};
var __thaw_bundle_require_maps = { "nf/index.js": {}, };
var __thaw_bundle_entry_key = "nf/index.js";
})(globalThis.require);"#;

#[test]
fn non_finite_numbers_cross_the_typed_abi_as_wire_nodes() {
    use std::ffi::CString;
    let bundle = CString::new(NON_FINITE).unwrap();
    assert_eq!(
        crate::host::thaw_tjs_register(c"nf".as_ptr(), bundle.as_ptr()),
        1
    );
    assert_eq!(
        typed_call("nf::kind", r#"[{"__thaw_tjs_num__":"NaN"}]"#).unwrap(),
        "\"nan\""
    );
    assert_eq!(
        typed_call("nf::kind", r#"[{"__thaw_tjs_num__":"Infinity"}]"#).unwrap(),
        "\"inf\""
    );
    assert_eq!(
        typed_call("nf::kind", r#"[{"__thaw_tjs_num__":"-Infinity"}]"#).unwrap(),
        "\"-inf\""
    );
    assert_eq!(
        typed_call(
            "nf::opts",
            r#"[{"breakLength":{"__thaw_tjs_num__":"Infinity"}}]"#
        )
        .unwrap(),
        "\"Infinity\""
    );
}

#[test]
fn a_bigint_and_negative_zero_cross_the_typed_abi_as_wire_nodes() {
    use std::ffi::CString;
    let bundle = CString::new(BIG_AND_ZERO).unwrap();
    assert_eq!(
        crate::host::thaw_tjs_register(c"bz".as_ptr(), bundle.as_ptr()),
        1
    );
    assert_eq!(
        typed_call(
            "bz::show",
            r#"[{"__thaw_tjs_bigint__":"12345678901234567890"}]"#
        )
        .unwrap(),
        "\"bigint:12345678901234567890\""
    );
    assert_eq!(
        typed_call("bz::neg", r#"[{"__thaw_tjs_num__":"-0"}]"#).unwrap(),
        "true"
    );
    assert_eq!(typed_call("bz::neg", "[0]").unwrap(), "false");
}

const CONTEXTS: &str = r#"module.exports = (function(require){
var __thaw_bundle_factories = {
"cx/index.js": function(module, exports, require) {
  var seen = new WeakSet();
  exports.create = function (o) { var c = o === undefined ? {} : o; seen.add(c); return c; };
  exports.has = function (c) { return seen.has(c); };
},
};
var __thaw_bundle_require_maps = { "cx/index.js": {}, };
var __thaw_bundle_entry_key = "cx/index.js";
})(globalThis.require);"#;

#[test]
fn a_returned_object_keeps_its_identity_only_behind_a_handle() {
    use std::ffi::CString;
    let bundle = CString::new(CONTEXTS).unwrap();
    assert_eq!(
        crate::host::thaw_tjs_register(c"cx".as_ptr(), bundle.as_ptr()),
        1
    );
    // `\u{2}` = a JsValue result: the object stays in the thaw-js heap, the caller gets its handle id
    let id: i64 = typed_call("\u{2}cx::create", "[{\"a\":1}]")
        .unwrap()
        .parse()
        .unwrap();
    let marker = format!("[{{\"__thaw_tjs_handle__\":{id}}}]");
    assert_eq!(typed_call("cx::has", &marker).unwrap(), "true");
    // a plain-data (Json) result is a copy: the realm does not recognise it when it comes back
    assert_eq!(
        typed_call("cx::create", "[{\"a\":1}]").unwrap(),
        "{\"a\":1}"
    );
    assert_eq!(typed_call("cx::has", "[{\"a\":1}]").unwrap(), "false");
    assert_eq!(crate::host::thaw_tjs_release_handle(id), 1);
}

#[test]
fn graph_wire_date_bigint_regexp_map_and_set_nodes_decode() {
    use crate::host::*;
    use std::ffi::{CStr, CString};
    let bundle = CString::new(MINI).unwrap();
    assert_eq!(thaw_tjs_register(c"gw".as_ptr(), bundle.as_ptr()), 1);
    let text_of = |wire: &str| {
        let wire = CString::new(wire).unwrap();
        let handle = thaw_tjs_retain_graph_result(wire.as_ptr());
        assert!(handle.error.is_null(), "{wire:?}");
        // SAFETY: a NUL-terminated string owned by the handle table.
        unsafe { CStr::from_ptr(thaw_tjs_handle_to_string(handle.value)) }
            .to_string_lossy()
            .into_owned()
    };
    let one = |node: &str| {
        format!(r#"{{"root":{{"r":0}},"nodes":[{node}],"leases":[],"napiLeases":[]}}"#)
    };
    assert!(text_of(&one(r#"{"d":17280000000}"#)).contains("1970"));
    assert_eq!(text_of(&one(r#"{"d":null}"#)), "Invalid Date");
    assert_eq!(
        text_of(&one(r#"{"bi":"123456789012345678901234567890"}"#)),
        "123456789012345678901234567890"
    );
    assert_eq!(text_of(&one(r#"{"re":["a+","gi",0]}"#)), "/a+/gi");
    let set = r#"{"root":{"r":0},"nodes":[{"s":{"r":1}},{"a":[{"v":1},{"v":2},{"v":2}]}],"leases":[],"napiLeases":[]}"#;
    assert_eq!(text_of(set), "[object Set]");
    let map = r#"{"root":{"r":0},"nodes":[{"m":{"r":1}},{"a":[{"r":2}]},{"a":[{"v":"k"},{"v":1}]}],"leases":[],"napiLeases":[]}"#;
    assert_eq!(text_of(map), "[object Map]");
}

#[cfg(feature = "intl")]
#[test]
fn intl_formats_numbers_dates_and_lists_through_the_native_icu_data() {
    let out = run(
        "console.log(new Intl.NumberFormat('de-DE').format(1234567.5));
         console.log(new Intl.PluralRules('en').select(1));
         console.log(new Intl.ListFormat('en').format(['a','b','c']));
         console.log(new Intl.DateTimeFormat('en-US',{timeZone:'UTC'}).format(new Date(0)));
         console.log(new Intl.Collator('en',{numeric:true}).compare('a2','a10'));",
    );
    assert_eq!(out.join("|"), "1.234.567,5|one|a, b, and c|1/1/1970|-1");
}

/// Node 22 `Intl.Collator({usage:'search'})` reference (ICU 78.2, CLDR 48.0; run
/// with LANG=en_US.UTF-8). One line per locale: 4 sensitivities (base, accent,
/// case, variant) x 17 pairs (see the JS below), each cell `L` = -1, `E` = 0,
/// `G` = 1. The `de-sort` line is the same cells under `usage:'sort'`.
/// Locales without their own search tailoring (fr, it, ...) must equal the
/// root search data (`und`). `ja` kana/prolonged-sound and `th`/`ko`
/// Hangul rows are not independently verified against a second ICU build.
#[cfg(feature = "intl")]
#[test]
fn intl_collator_search_usage_matches_node_22() {
    let out = run(r#"
        const sens = ['base','accent','case','variant'];
        const pairs = [['a','ä'],['ä','a'],['a','ae'],['ä','ae'],['a','A'],['a','á'],['n','ñ'],['v','w'],['ㄱ','가'],['ก','ข'],['あ','ア'],['か','が'],['ー','あ'],['z','Å'],['ä','z'],['o','ö'],['å','z']];
        const sym = x => x < 0 ? 'L' : x > 0 ? 'G' : 'E';
        const row = (loc, usage) => {
          let s = '';
          for (const se of sens) for (const [a, b] of pairs)
            s += sym(new Intl.Collator(loc, {usage, sensitivity: se}).compare(a, b));
          return s;
        };
        for (const loc of ['de','sv','es','da','fi','ko','nb','tr','ja','zh','th','en','fr','it','pt','nl','pl','ru','und'])
          console.log(loc + ' ' + row(loc, 'search'));
        console.log('de-sort ' + row('de', 'sort'));
    "#);
    assert_eq!(
        out,
        [
            "de LGLEEEELLLEELGLLLLGLGELLLLLELLGLLLLGLELEELLLEELGLLLLGLGLLLLLLLLLGLLL",
            "sv LGLGEEELLLEELLGLGLGLGELLLLLELLLGLGLGLGLEELLLEELLGLGLGLGLLLLLLLLLLGLG",
            "es EELLEELLLLEELGLELLGLLELLLLLELLGLLLEELLLELLLLEELGLELLGLLLLLLLLLLLGLLL",
            "da LGLGEEELLLEELLGLGLGLGELLLLLELLLGLGLGLGLEELLLEELLGLGLGLGLLLLLLLLLLGLG",
            "fi LGLGEEELLLEELLGLGLGLGELLLLLELLLGLGLGLGLEELLLEELLGLGLGLGLLLLLLLLLLGLG",
            "ko EELLEEELLLEELGLELLGLLELLLLLELLGLLLEELLLEELLLEELGLELLGLLLLLLLLLLLGLLL",
            "nb LGLGEEELLLEELLGLGLGLGELLLLLELLLGLGLGLGLEELLLEELLGLGLGLGLLLLLLLLLLGLG",
            "tr EELLEEELLLEELGLLLLGLLELLLLLELLGLLLEELLLEELLLEELGLLLLGLLLLLLLLLLLGLLL",
            "ja EELLEEELLLEELGLELLGLLELLLLLELLGLLLEELLLEELLLEELGLELLGLLLLLLLLLLLGLLL",
            "zh EELLEEELLLEELGLELLGLLELLLLLELLGLLLEELLLEELLLEELGLELLGLLLLLLLLLLLGLLL",
            "th EELLEEELLLEELGLELLGLLELLLLLELLGLLLEELLLEELLLEELGLELLGLLLLLLLLLLLGLLL",
            "en EELLEEELLLEELGLELLGLLELLLLLELLGLLLEELLLEELLLEELGLELLGLLLLLLLLLLLGLLL",
            "fr EELLEEELLLEELGLELLGLLELLLLLELLGLLLEELLLEELLLEELGLELLGLLLLLLLLLLLGLLL",
            "it EELLEEELLLEELGLELLGLLELLLLLELLGLLLEELLLEELLLEELGLELLGLLLLLLLLLLLGLLL",
            "pt EELLEEELLLEELGLELLGLLELLLLLELLGLLLEELLLEELLLEELGLELLGLLLLLLLLLLLGLLL",
            "nl EELLEEELLLEELGLELLGLLELLLLLELLGLLLEELLLEELLLEELGLELLGLLLLLLLLLLLGLLL",
            "pl EELLEEELLLEELGLELLGLLELLLLLELLGLLLEELLLEELLLEELGLELLGLLLLLLLLLLLGLLL",
            "ru EELLEEELLLEELGLELLGLLELLLLLELLGLLLEELLLEELLLEELGLELLGLLLLLLLLLLLGLLL",
            "und EELLEEELLLEELGLELLGLLELLLLLELLGLLLEELLLEELLLEELGLELLGLLLLLLLLLLLGLLL",
            "de-sort EELLEEELLLEELGLELLGLLELLLLLELLGLLLEELLLEELLLEELGLELLGLLLLLLLLLLLGLLL",
        ]
    );
}

/// Node 22 reference for the non-matrix `usage:'search'` surface: option
/// handling, `resolvedOptions`, `supportedLocalesOf`, sorting, and the
/// `root` / bad-usage RangeErrors.
#[cfg(feature = "intl")]
#[test]
fn intl_collator_search_options_match_node_22() {
    let out = run(r#"
        const r = f => { try { return String(f()); } catch (e) { return 'ERR ' + e.name; } };
        const c = (loc, o) => new Intl.Collator(loc, o);
        console.log(r(() => c('de-u-co-search', {usage:'search'}).compare('a', 'ä')));
        console.log(r(() => c('de-u-co-search', {usage:'search'}).resolvedOptions().locale));
        console.log(r(() => c('de-u-co-search', {usage:'search'}).resolvedOptions().collation));
        console.log(r(() => Intl.Collator.supportedLocalesOf(['de','en','xx-zz','fr-u-co-search']).join(',')));
        console.log(r(() => c('root', {usage:'search'}).compare('a','b')));
        console.log(r(() => c('de', {usage:'bogus'}).resolvedOptions().usage));
        console.log(r(() => c('de').resolvedOptions().usage));
        console.log(r(() => c('de', {usage:'search', ignorePunctuation:true}).compare('a-b', 'ab')));
        console.log(r(() => c('de', {usage:'search', numeric:true}).compare('a2', 'a10')));
        console.log(r(() => c('de', {usage:'search', numeric:true}).compare('ä2', 'a10')));
        console.log(r(() => c('de', {usage:'search', caseFirst:'upper'}).compare('a', 'A')));
        console.log(r(() => c('de', {usage:'search', caseFirst:'lower'}).compare('a', 'A')));
        console.log(r(() => c('de', {usage:'sort', caseFirst:'upper'}).compare('a', 'A')));
        console.log(r(() => c('de', {usage:'search', sensitivity:'case'}).compare('a', 'A')));
        console.log(r(() => c('de', {usage:'search', sensitivity:'case'}).compare('ä', 'a')));
        console.log(r(() => [...['ä','a','z','ae','Å']].sort(c('sv', {usage:'search'}).compare).join(' ')));
        console.log(r(() => [...['ä','a','z','ae','Å']].sort(c('de', {usage:'search'}).compare).join(' ')));
        console.log(r(() => [...['ä','a','z','ae','Å']].sort(c('de').compare).join(' ')));
        console.log(r(() => JSON.stringify(c('de', {usage:'search'}).resolvedOptions())));
    "#);
    assert_eq!(
        out,
        [
            "-1",
            "de",
            "default",
            "de,en,fr-u-co-search",
            "ERR RangeError",
            "ERR RangeError",
            "sort",
            "0",
            "-1",
            "1",
            "1",
            "-1",
            "1",
            "-1",
            "1",
            "a ae z Å ä",
            "a Å ae ä z",
            "a Å ä ae z",
            "{\"locale\":\"de\",\"usage\":\"search\",\"sensitivity\":\"variant\",\"ignorePunctuation\":false,\"collation\":\"default\",\"numeric\":false,\"caseFirst\":\"false\"}",
        ]
    );
}

#[cfg(feature = "intl")]
#[test]
fn intl_date_time_format_reports_parts_range_and_resolved_options() {
    let out = run(
        "const f = new Intl.DateTimeFormat('en-US',{timeZone:'UTC',year:'numeric',month:'short',day:'2-digit'});
         const d = new Date(Date.UTC(2024,0,5));
         console.log(f.formatToParts(d).map(p => p.type).join());
         console.log(typeof f.formatRange(d, new Date(Date.UTC(2024,0,9))));
         console.log(f.resolvedOptions().timeZone);",
    );
    assert_eq!(out.join("|"), "month,literal,day,literal,year|string|UTC");
}

#[cfg(feature = "intl")]
#[test]
fn intl_tolocale_methods_delegate_to_intl_formatters() {
    let out = run(
        "console.log((0.5).toLocaleString('en-US',{style:'percent'}));
         console.log((1234.5).toLocaleString('de-DE'));
         console.log((12345n).toLocaleString('de-DE'));
         console.log([1234.5, 1234].toLocaleString('de-DE'));
         console.log(new Date(0).toLocaleDateString('de-DE',{timeZone:'UTC'}));
         console.log(new Date(0).toLocaleDateString('en-US',{timeZone:'UTC',dateStyle:'full'}));
         console.log(new Date(NaN).toLocaleString('de-DE'));
         console.log('a'.localeCompare('b','sv'), 'ä'.localeCompare('z','sv'), 'a'.localeCompare('b'));
         console.log('a'.localeCompare('A',undefined,{sensitivity:'base'}), 'item10'.localeCompare('item9',undefined,{numeric:true}));
         console.log('İ'.toLocaleLowerCase('tr'), 'i'.toLocaleUpperCase('tr'), 'I'.toLocaleLowerCase('az'));
         console.log('I\\u0307'.toLocaleLowerCase('tr'), 'i\\u0307\\u0300'.toLocaleUpperCase('lt') === 'I\\u0300');
         console.log(Number.prototype.toLocaleString.length, Date.prototype.toLocaleDateString.length, String.prototype.localeCompare.length, Array.prototype.toLocaleString.length);
         console.log(Object.getOwnPropertyDescriptor(Number.prototype,'toLocaleString').enumerable);
         try { Number.prototype.toLocaleString.call('5'); console.log('no throw'); } catch (e) { console.log(e.name); }
         try { 'a'.localeCompare('b','x_y'); console.log('no throw'); } catch (e) { console.log(e.name); }",
    );
    assert_eq!(
        out,
        [
            "50%",
            "1.234,5",
            "12.345",
            "1.234,5,1.234",
            "1.1.1970",
            "Thursday, January 1, 1970",
            "Invalid Date",
            "-1 1 -1",
            "0 1",
            "i İ ı",
            "i true",
            "0 0 1 0",
            "false",
            "TypeError",
            "RangeError",
        ]
    );
}

#[cfg(not(feature = "intl"))]
#[test]
fn tolocale_without_intl_feature_keeps_the_en_us_natives() {
    let out = run("console.log(typeof Intl);
         console.log((1234.5).toLocaleString(), (1234567n).toLocaleString());
         console.log(new Date(0).toLocaleDateString('de-DE',{timeZone:'UTC'}));
         console.log('a'.localeCompare('b'), 'a'.localeCompare('A'));
         console.log([1234.5, 'x'].toLocaleString());");
    assert_eq!(
        out,
        [
            "undefined",
            "1,234.5 1,234,567",
            "1/1/1970",
            "-1 -1",
            "1,234.5,x"
        ]
    );
}

#[cfg(feature = "intl")]
#[test]
fn scan_knows_intl_globals_and_namespace_prototype_methods() {
    let src = "module.exports = (function(require) {
var __thaw_bundle_factories = {
\"p/index.js\": function(module, exports, require) {
  exports.a = function (d) { return new Intl.DateTimeFormat('en').formatRange(d, d) + Intl.NumberFormat.supportedLocalesOf; };
},
};
var __thaw_bundle_require_maps = { \"p/index.js\": {}, };
var __thaw_bundle_entry_key = \"p/index.js\";
})(globalThis.require);";
    let report = crate::scan::scan_bundle(src).ok().unwrap();
    assert!(report.is_clean(), "{:?}", report.blockers);
}

/// Run `src` through the full event loop (child processes are polled there) and return the log lines.
fn run_loop(src: &str) -> String {
    let mut it = Interp::new();
    it.run(src).expect("script runs");
    it.run_event_loop().expect("loop runs");
    it.out.join("|")
}

const CHILD_SHIM: &str = r#"
function hexs(h) { var s = ''; for (var i = 0; i < h.length; i += 2) s += String.fromCharCode(parseInt(h.slice(i, i + 2), 16)); return s; }
var logs = [];
globalThis.__thaw_poll_platform_events = function () {
  JSON.parse(__thaw_child_process_poll()).forEach(function (e) {
    logs.push(e.type + (e.value !== undefined ? ':' + hexs(e.value) : '') + (e.type === 'exit' || e.type === 'exited' ? ':' + e.code + '/' + e.signal : '') + (e.code && e.type === 'error' ? ':' + e.code : ''));
  });
};
function waitFor(pred, then, n) { if (pred() || n <= 0) return then(); setTimeout(function () { waitFor(pred, then, n - 1); }, 5); }
"#;

#[test]
fn child_process_async_orders_output_before_close() {
    let src = format!(
        "{CHILD_SHIM}
__thaw_child_process_spawn('/bin/sh', JSON.stringify(['-c', 'echo out; echo err >&2; exit 3']), JSON.stringify({{stdio: ['ignore','pipe','pipe']}}));
process.on('exit', function () {{ console.log(logs.join(',')); }});"
    );
    let out = run_loop(&src);
    assert!(out.starts_with("spawn,"), "{out}");
    assert!(
        out.contains("stdout:out|") && out.contains("stderr:err|"),
        "{out}"
    );
    // `exited` (the process ended) may precede the last pipe data; `exit` (close) always comes last.
    assert!(out.ends_with(",exit:3/null"), "{out}");
    let exited = out.find("exited:3/null").expect("exited event");
    assert!(exited < out.rfind(",exit:3/null").unwrap(), "{out}");
}

#[test]
fn child_process_keeps_loop_alive_and_reports_signal_and_spawn_error() {
    let src = format!(
        "{CHILD_SHIM}
var h = __thaw_child_process_spawn('/bin/sleep', JSON.stringify(['5']), JSON.stringify({{}}));
setTimeout(function () {{ console.log(__thaw_child_process_kill(h, 15)); }}, 50);
__thaw_child_process_spawn('/nonexistent/x', '[]', '{{}}');
process.on('exit', function () {{ console.log(logs.join(',')); }});"
    );
    let out = run_loop(&src);
    assert!(out.starts_with("true|"), "{out}");
    assert!(
        out.contains("error:ENOENT") && out.contains("exit:null/15"),
        "{out}"
    );
}

/// The v3 shape: a realm WITHOUT the child_process hook starts a child (its own native spawn) while the hook lives in
/// another realm. The loop enters the first-registered realm first, so before the fix it spun forever.
#[test]
fn child_spawn_from_a_realm_without_the_hook_is_drained_by_the_hook_realm() {
    let code = run_loop_or_fail(|| {
        register_exit_package(
            "cpb",
            "exports.go = function () { __thaw_child_process_spawn('/nonexistent/x', '[]', '{}'); };",
        );
        register_exit_package(
            "cpa",
            &format!(
                "{CHILD_SHIM}
                 var inner = globalThis.__thaw_poll_platform_events;
                 globalThis.__thaw_poll_platform_events = function () {{
                   inner();
                   if (logs.indexOf('error:ENOENT') >= 0) process.exitCode = 0;
                 }};
                 process.exitCode = 5;"
            ),
        );
        typed_call("cpb::go", "[]").expect("spawn");
    });
    assert_eq!(code, 0);
}

#[test]
fn child_process_stdin_env_cwd_and_sync() {
    let src = format!(
        "{CHILD_SHIM}
var h = __thaw_child_process_spawn('/bin/cat', '[]', JSON.stringify({{cwd: '/'}}));
__thaw_child_process_stdin(h, '68690a', false);
__thaw_child_process_stdin(h, '', true);
var r = JSON.parse(__thaw_child_process_sync('/bin/sh', JSON.stringify(['-c', 'echo $FOO; pwd; cat; exit 2']), JSON.stringify({{env: {{FOO: 'bar'}}, cwd: '/tmp', input: '78'}})));
console.log(r.status, hexs(r.stdout).replace(/\\n/g, '+'));
var t = JSON.parse(__thaw_child_process_sync('/bin/sleep', JSON.stringify(['5']), JSON.stringify({{timeout: 50, killSignal: 9}})));
console.log(t.timedOut, t.signal);
setTimeout(function () {{ console.log(logs.join(',')); }}, 300);"
    );
    let out = run_loop(&src);
    assert!(out.starts_with("2 bar+/tmp+x|true 9|"), "{out}");
    assert!(out.contains("stdout:hi|"), "{out}");
}

/// Node 22 (3 probe runs, non-root uid 1000): a credential the kernel refuses (uid 0 from a non-root caller) is a
/// SYNCHRONOUS throw from spawn/exec/execFile/fork with code 'EPERM', syscall 'spawn', errno -1, message
/// 'spawn EPERM'; the child never starts. spawnSync reports it on result.error instead.
#[cfg(unix)]
#[test]
fn child_process_refused_credential_throws_synchronously_like_node() {
    // SAFETY: geteuid has no preconditions.
    if unsafe { libc::geteuid() } == 0 {
        return; // a root caller may setuid(0): Node's EPERM case needs a non-root process
    }
    let src = format!(
        "{CHILD_SHIM}
try {{ console.log('returned', __thaw_child_process_spawn('/bin/true', '[]', JSON.stringify({{uid: 0}}))); }}
catch (e) {{ console.log('threw', e.code, e.syscall, e.errno, e.message); }}
var r = JSON.parse(__thaw_child_process_sync('/bin/true', '[]', JSON.stringify({{gid: 0}})));
console.log('sync', r.code, r.error !== undefined);
// control child, allowed to start: its 'exit' proves the loop polled after the refused attempt
__thaw_child_process_spawn('/bin/true', '[]', '{{}}');
waitFor(function () {{ return logs.some(function (l) {{ return l.indexOf('exit:') === 0; }}); }}, function () {{ console.log(logs.join(',')); }}, 300);"
    );
    let out = run_loop(&src);
    assert!(
        out.starts_with("threw EPERM spawn -1 spawn EPERM|"),
        "{out}"
    );
    assert!(out.contains("sync EPERM true|"), "{out}");
    assert!(out.contains("exit:0/null"), "{out}");
    // the start never happened: the only 'spawn' event is the control child's, and no async 'error' event
    assert_eq!(out.matches("spawn,").count(), 1, "{out}");
    assert!(!out.contains("error:EPERM"), "{out}");
}

/// Node 22: uid/gid equal to the caller's own ids start normally (setuid/setgid to self succeed for any user).
/// uid -1 is a synchronous EINVAL (errno -22) in Node.
#[cfg(unix)]
#[test]
fn child_process_own_credentials_start_and_minus_one_is_einval_like_node() {
    // SAFETY: getuid/getgid have no preconditions.
    let (uid, gid) = unsafe { (libc::getuid(), libc::getgid()) };
    let src = format!(
        "{CHILD_SHIM}
var h = __thaw_child_process_spawn('/bin/true', '[]', JSON.stringify({{uid: {uid}, gid: {gid}}}));
console.log('started', h > 0);
try {{ __thaw_child_process_spawn('/bin/true', '[]', JSON.stringify({{uid: -1}})); console.log('returned'); }}
catch (e) {{ console.log('threw', e.code, e.syscall, e.errno, e.message); }}
console.log('sync', JSON.parse(__thaw_child_process_sync('/bin/true', '[]', JSON.stringify({{uid: -1}}))).code);
waitFor(function () {{ return logs.some(function (l) {{ return l.indexOf('exit:') === 0; }}); }}, function () {{ console.log(logs.join(',')); }}, 300);"
    );
    let out = run_loop(&src);
    assert!(
        out.starts_with("started true|threw EINVAL spawn -22 spawn EINVAL|sync EINVAL|"),
        "{out}"
    );
    assert!(out.contains("exit:0/null"), "{out}");
}

#[test]
fn scan_knows_fetch_globals_and_tolerates_service_worker_listener() {
    let blocked = MINI.replace(
        "exports.VERSION = '1.0';",
        "exports.F = () => { addEventListener('fetch', () => {}); return [new Request('http://a/'), new Response(''), new Headers(), new FormData(), new TransformStream(), new TextEncoderStream(), crypto.subtle.digest]; };",
    );
    let r = crate::scan::scan_bundle(&blocked).ok().unwrap();
    assert!(r.is_clean(), "{:?}", r.blockers);
}

#[test]
fn in_operator_sees_array_length() {
    assert_eq!(
        one("console.log('length' in [1,2], 'length' in [], 1 in [5,6], 2 in [5,6], 'x' in [])"),
        "true true true false false"
    );
}

const CHEERIO_UNDICI: &str = r#"module.exports = (function(require){
var __thaw_bundle_factories = {
"cheerio/index.js": function(module, exports, require) {
  var undici = require('undici');
  exports.ok = function () { return 1; };
  exports.fromURL = function () { return new undici.Client('http://a'); };
},
"undici/index.js": function(module, exports, require) { WebAssembly.compile; new MessageChannel(); },
};
var __thaw_bundle_require_maps = { "cheerio/index.js": {"undici": "undici/index.js"}, "undici/index.js": {}, };
var __thaw_bundle_entry_key = "cheerio/index.js";
})(globalThis.require);"#;

#[test]
fn cheerio_undici_is_stubbed_with_a_clear_error() {
    // the scan no longer sees undici's WebAssembly/MessageChannel use ...
    let r = crate::scan::scan_bundle(CHEERIO_UNDICI).ok().unwrap();
    assert!(r.is_clean(), "{:?}", r.blockers);
    // ... the rest of the package loads and runs, and fromURL fails loudly instead of silently
    let mut p = crate::host::Package::load(CHEERIO_UNDICI).unwrap();
    assert!(p.call("ok", &[]).is_ok());
    let e = format!("{:?}", p.call("fromURL", &[]));
    assert!(e.contains("undici is not available"), "{e}");
}

#[test]
fn cheerio_undici_stub_comes_from_a_single_parse() {
    let parts = crate::scan::parse_bundle(CHEERIO_UNDICI).ok().unwrap();
    let stubs = parts
        .factories
        .iter()
        .filter(|(k, _)| k == "thaw-js:undici-unavailable")
        .count();
    assert_eq!(stubs, 1);
    assert_eq!(
        parts.require_maps["cheerio/index.js"]["undici"],
        "thaw-js:undici-unavailable"
    );
    // a bundle that only looks like cheerio's (no require of `undici/`) keeps no stub factory
    let plain = CHEERIO_UNDICI.replace(r#""undici": "undici/index.js""#, "");
    let parts = crate::scan::parse_bundle(&plain).ok().unwrap();
    assert!(parts
        .factories
        .iter()
        .all(|(k, _)| k != "thaw-js:undici-unavailable"));
}

use crate::host::Native;

// A package bundle that embeds the retired-engine form of `node:worker_threads` (crates/thaw-registry builtins/system/workers.rs:
// natives `__thaw_worker_poll`, `__thaw_native_workers`, `__thaw_vm_contexts`, and `require('node:stream')`).
const QJS_WORKER_BUNDLE: &str = r#"module.exports = (function(require){
var __thaw_bundle_factories = {
"app/index.js": function(module, exports, require) {
  var wt = require('node:worker_threads');
  exports.isMain = function () { return wt.isMainThread; };
  exports.workerType = function () { return typeof wt.Worker; };
  exports.isThawForm = function () { return wt === globalThis.__thaw_worker_threads_exports; };
},
"node:worker_threads": function(module, exports, require) {
  var workerStream = require('node:stream'), WorkerReadable = workerStream.Readable;
  var environmentData = globalThis.__thaw_worker_environment_data || (globalThis.__thaw_worker_environment_data = new Map());
  var nativeWorkers = globalThis.__thaw_native_workers || (globalThis.__thaw_native_workers = new Map());
  var contexts = globalThis.__thaw_vm_contexts;
  function poll() { return __thaw_worker_poll(); }
  module.exports = { isMainThread: false, Worker: WorkerReadable, poll: poll, contexts: contexts };
},
"node:stream": function(module, exports) { exports.Readable = function () {}; exports.Writable = function () {}; },
};
var __thaw_bundle_require_maps = { "app/index.js": {"node:worker_threads": "node:worker_threads"}, "node:worker_threads": {"node:stream": "node:stream"}, "node:stream": {}, };
var __thaw_bundle_entry_key = "app/index.js";
})(globalThis.require);"#;

#[test]
fn embedded_legacy_worker_threads_is_substituted_with_the_thaw_js_form() {
    // red before the substitution: the retired-engine natives are blockers
    let r = crate::scan::scan_bundle(QJS_WORKER_BUNDLE).ok().unwrap();
    assert!(r.is_clean(), "{:?}", r.blockers);
    // green: the package loads, and its worker_threads is the thaw-js module object (the `new Worker` path)
    let mut p = crate::host::Package::load(QJS_WORKER_BUNDLE).unwrap();
    assert_eq!(p.call("isMain", &[]).ok(), Some(Native::Bool(true)));
    assert_eq!(
        p.call("workerType", &[]).ok(),
        Some(Native::Str("function".into()))
    );
    assert_eq!(p.call("isThawForm", &[]).ok(), Some(Native::Bool(true)));
}

#[test]
fn embedded_module_factory_runs_in_module_loader_mode() {
    // a package that embeds node:module (createRequire, isBuiltin read the loader globals)
    const BUNDLE: &str = r#"module.exports = (function(require){
var __thaw_bundle_builtin_names = Object.freeze(["path","module"]);
var __thaw_bundle_factories = {
"app/index.js": function(module, exports, require, requireAsync, __filename) {
  var m = require('node:module');
  exports.ok = function () { return m.isBuiltin('path') && typeof m.createRequire === 'function'; };
  exports.join = function () { return m.createRequire(__filename)('path').join('a', 'b'); };
},
"node:module": function(module, exports) {
  exports.isBuiltin = function (n) { return __thaw_bundle_builtin_names.indexOf(n) >= 0; };
  exports.createRequire = function (base) { return __thaw_bundle_create_require(base); };
},
"node:path": function(module, exports) { exports.join = function () { return Array.prototype.join.call(arguments, '/'); }; },
};
var __thaw_bundle_require_maps = { "app/index.js": {"node:module": "node:module"}, "node:module": {}, "node:path": {}, };
var __thaw_bundle_entry_key = "app/index.js";
})(globalThis.require);"#;
    // red before PR-2: the loader globals are blockers because the entry is not node:module
    let r = crate::scan::scan_bundle(BUNDLE).ok().unwrap();
    assert!(r.is_clean(), "{:?}", r.blockers);
    let mut p = crate::host::Package::load(BUNDLE).unwrap();
    assert_eq!(p.call("ok", &[]).ok(), Some(Native::Bool(true)));
    assert_eq!(p.call("join", &[]).ok(), Some(Native::Str("a/b".into())));
}

#[test]
fn electron_default_app_probe_is_tolerated() {
    // `isElectronApp() && !process.defaultApp`: isElectronApp is false on Node and thaw-js, so the read never runs
    const BUNDLE: &str = r#"module.exports = (function(require){
var __thaw_bundle_factories = {
"app/index.js": function(module, exports) {
  function isElectronApp() { return false; }
  exports.probe = function () { return isElectronApp() && !process.defaultApp; };
},
};
var __thaw_bundle_require_maps = { "app/index.js": {}, };
var __thaw_bundle_entry_key = "app/index.js";
})(globalThis.require);"#;
    // red before PR-2: builtin:process.defaultApp is a blocker
    let r = crate::scan::scan_bundle(BUNDLE).ok().unwrap();
    assert!(r.is_clean(), "{:?}", r.blockers);
    let mut p = crate::host::Package::load(BUNDLE).unwrap();
    assert_eq!(p.call("probe", &[]).ok(), Some(Native::Bool(false)));
}

// ----- graph callbacks and awaited Promises -----

const GRAPH_BUNDLE: &str = r#"module.exports = (function(require){
var __thaw_bundle_factories = {
"gr/index.js": function(module, exports, require) {
  exports.echo = function (f) { var o = { k: 3 }; return f(o) === o; };
  exports.number = function (f) { return f({ k: 1 }) + 1; };
  exports.later = function () { return new Promise(function (r) { setTimeout(function () { r(42); }, 1); }); };
  exports.laterThrow = function () { return new Promise(function (_, j) { setTimeout(function () { j(new Error('late')); }, 1); }); };
},
};
var __thaw_bundle_require_maps = { "gr/index.js": {}, };
var __thaw_bundle_entry_key = "gr/index.js";
})(globalThis.require);"#;

/// A graph-callback adapter: consumes the `[this, object]` wire like `thaw_json_graph_decode`, then
/// answers with the object lease it received (identity echo) or the number 7.
unsafe extern "C" fn graph_adapter(
    context: *const std::ffi::c_void,
    wire: *const std::ffi::c_char,
) -> *mut std::ffi::c_char {
    let text = unsafe { std::ffi::CStr::from_ptr(wire) }
        .to_str()
        .unwrap()
        .to_string();
    assert!(unsafe { thaw_arena::take_owned_graph_wire(wire) });
    // a live object crosses as `{"hdo":id}` (an object or function handle) or `{"hdl":id}`
    let id = text
        .split_once("\"hdo\":")
        .or_else(|| text.split_once("\"hdl\":"))
        .map(|(_, rest)| rest)
        .and_then(|rest| rest.split('}').next())
        .and_then(|n| n.parse::<i64>().ok())
        .expect("the object argument is a handle lease");
    let echo = !context.is_null();
    let answer = if echo {
        crate::host::thaw_tjs_retain_handle(id);
        format!("{{\"root\":{{\"r\":0}},\"nodes\":[{{\"hdl\":{id}}}],\"leases\":[{id}],\"napiLeases\":[]}}")
    } else {
        "{\"root\":{\"v\":7},\"nodes\":[],\"leases\":[],\"napiLeases\":[]}".to_string()
    };
    crate::host::thaw_tjs_release_handle(id);
    let ptr = thaw_arena::owned_string(answer);
    assert!(unsafe { thaw_arena::register_owned_graph_wire(ptr) });
    ptr
}

#[test]
fn graph_callbacks_receive_live_objects_and_return_graph_wires() {
    use crate::host::*;
    let source = std::ffi::CString::new(GRAPH_BUNDLE).unwrap();
    assert_eq!(thaw_tjs_register(c"gr".as_ptr(), source.as_ptr()), 1);
    let handle_of = |context: *const std::ffi::c_void| {
        let made = thaw_tjs_register_native_callback_graph(
            graph_adapter as *const _,
            context,
            0,
            1,
            0,
            std::ptr::null(),
            0,
        );
        assert!(made.error.is_null() && made.value > 0);
        made.value
    };
    let echo = handle_of(std::ptr::dangling());
    let number = handle_of(std::ptr::null());
    let call = |export: &str, callback: u64| {
        let function = thaw_tjs_get_global(
            std::ffi::CString::new(format!("gr::{export}"))
                .unwrap()
                .as_ptr(),
        );
        assert!(function > 0);
        let wire = std::ffi::CString::new(format!(
            "{{\"root\":{{\"r\":0}},\"nodes\":[{{\"a\":[{{\"r\":1}}]}},{{\"hdl\":{callback}}}]}}"
        ))
        .unwrap();
        thaw_tjs_retain_handle(callback as i64);
        let result =
            thaw_tjs_call_handle_handle_graph_args_result(function as u64, wire.as_ptr(), false);
        assert!(result.error.is_null(), "{export}");
        result.value
    };
    assert_eq!(
        unsafe { std::ffi::CStr::from_ptr(thaw_tjs_handle_to_string(call("echo", echo))) }
            .to_str()
            .unwrap(),
        "true"
    );
    assert_eq!(
        unsafe { std::ffi::CStr::from_ptr(thaw_tjs_handle_to_string(call("number", number))) }
            .to_str()
            .unwrap(),
        "8"
    );
}

const MASK_BUNDLE: &str = r#"module.exports = (function(require){
var __thaw_bundle_factories = {
"mk/index.js": function(module, exports, require) {
  exports.make = function () { return new Error('boom'); };
},
};
var __thaw_bundle_require_maps = { "mk/index.js": {}, };
var __thaw_bundle_entry_key = "mk/index.js";
})(globalThis.require);"#;

thread_local! {
    /// What `mask_adapter` saw per call: the wire text and `String(value)` of each handle lease it carried.
    static MASK_SEEN: std::cell::RefCell<Vec<(String, Vec<String>)>> =
        const { std::cell::RefCell::new(Vec::new()) };
}

/// A graph-callback adapter that records its wire, reads each handle lease the way the compiled side
/// would, then releases it. It answers `undefined`.
unsafe extern "C" fn mask_adapter(
    _context: *const std::ffi::c_void,
    wire: *const std::ffi::c_char,
) -> *mut std::ffi::c_char {
    let text = unsafe { std::ffi::CStr::from_ptr(wire) }
        .to_str()
        .unwrap()
        .to_string();
    assert!(unsafe { thaw_arena::take_owned_graph_wire(wire) });
    let mut shown = Vec::new();
    // an object handle is `{"hdo":id}`, any other handle `{"hdl":id}`
    let text = text.replace("\"hdo\":", "\"hdl\":");
    for part in text.split("\"hdl\":").skip(1) {
        let id: i64 = part.split('}').next().unwrap().parse().unwrap();
        let value = crate::host::thaw_tjs_handle_to_string(id as u64);
        shown.push(
            unsafe { std::ffi::CStr::from_ptr(value) }
                .to_str()
                .unwrap()
                .to_string(),
        );
        unsafe { thaw_arena::destroy_string(value) };
        crate::host::thaw_tjs_release_handle(id);
    }
    MASK_SEEN.with(|s| s.borrow_mut().push((text, shown)));
    let ptr = thaw_arena::owned_string(
        "{\"root\":{\"u\":1},\"nodes\":[],\"leases\":[],\"napiLeases\":[]}",
    );
    assert!(unsafe { thaw_arena::register_owned_graph_wire(ptr) });
    ptr
}

fn mask_callback(mask: u64) -> u64 {
    mask_callback_with_arity(mask, 1)
}

fn mask_callback_with_arity(mask: u64, arity: u64) -> u64 {
    let made = crate::host::thaw_tjs_register_native_callback_graph(
        mask_adapter as *const _,
        std::ptr::null(),
        mask,
        arity,
        0,
        std::ptr::null(),
        0,
    );
    assert!(made.error.is_null() && made.value > 0);
    made.value
}

/// Call the callback `callback` with one argument given as wire nodes `nodes` (root = node 0's array).
fn call_mask_callback(callback: u64, nodes: &str) {
    let wire =
        std::ffi::CString::new(format!("{{\"root\":{{\"r\":0}},\"nodes\":[{nodes}]}}")).unwrap();
    let result =
        crate::host::thaw_tjs_call_handle_handle_graph_args_result(callback, wire.as_ptr(), false);
    assert!(result.error.is_null());
}

fn seen_calls() -> Vec<(String, Vec<String>)> {
    MASK_SEEN.with(|s| std::mem::take(&mut *s.borrow_mut()))
}

#[test]
fn graph_mask_passes_primitive_jsvalue_arguments_as_handles() {
    use crate::host::*;
    let source = std::ffi::CString::new(MASK_BUNDLE).unwrap();
    assert_eq!(thaw_tjs_register(c"mk".as_ptr(), source.as_ptr()), 1);
    // bit 0: the callback's first declared parameter is a JsValue
    let callback = mask_callback(1);
    for (arg, shown) in [
        (r#"{"v":null}"#, "null"),
        (r#"{"u":1}"#, "undefined"),
        (r#"{"v":"hello"}"#, "hello"),
    ] {
        call_mask_callback(callback, &format!(r#"{{"a":[{arg}]}}"#));
        let seen = seen_calls();
        assert_eq!(seen.len(), 1);
        // items: [this, arg]; `this` stays inline, the argument is a handle lease
        assert!(
            seen[0].0.contains(r#""a":[{"u":1},{"r":1}]"#),
            "{}",
            seen[0].0
        );
        assert_eq!(seen[0].1, [shown]);
    }
}

#[test]
fn graph_mask_two_jsvalue_params_lease_both_as_nonzero_handles() {
    use crate::host::*;
    let source = std::ffi::CString::new(MASK_BUNDLE).unwrap();
    assert_eq!(thaw_tjs_register(c"mk".as_ptr(), source.as_ptr()), 1);
    // bits 0 and 1: both declared parameters are JsValue (the class-instance shape)
    let callback = mask_callback_with_arity(0x3, 2);
    call_mask_callback(callback, r#"{"a":[{"v":"first"},{"v":"second"}]}"#);
    let seen = seen_calls();
    assert_eq!(seen.len(), 1);
    assert_eq!(seen[0].0.matches("\"hdl\":").count(), 2, "{}", seen[0].0);
    assert!(!seen[0].0.contains("\"hdl\":0"), "{}", seen[0].0);
    assert_eq!(seen[0].1, ["first", "second"]);
}

#[test]
fn graph_mask_zero_keeps_primitive_arguments_inline() {
    use crate::host::*;
    let source = std::ffi::CString::new(MASK_BUNDLE).unwrap();
    assert_eq!(thaw_tjs_register(c"mk".as_ptr(), source.as_ptr()), 1);
    let callback = mask_callback(0);
    call_mask_callback(callback, r#"{"a":[{"v":null}]}"#);
    let seen = seen_calls();
    assert_eq!(
        seen[0].0,
        r#"{"root":{"r":0},"nodes":[{"a":[{"u":1},{"v":null}]}],"leases":[],"napiLeases":[]}"#
    );
    assert!(seen[0].1.is_empty());
}

#[test]
fn graph_mask_frames_error_arguments_at_str_positions() {
    use crate::host::*;
    let source = std::ffi::CString::new(MASK_BUNDLE).unwrap();
    assert_eq!(thaw_tjs_register(c"mk".as_ptr(), source.as_ptr()), 1);
    // `make()` returns a live `Error`; hand it to the callback as a lease
    let make = thaw_tjs_get_global(c"mk::make".as_ptr());
    assert!(make > 0);
    let error = thaw_tjs_call_handle_handle_graph_args_result(
        make as u64,
        c"{\"root\":{\"r\":0},\"nodes\":[{\"a\":[]}]}".as_ptr(),
        false,
    );
    assert!(error.error.is_null() && error.value > 0);
    thaw_tjs_retain_handle(error.value as i64);
    // bit 32: the callback's first declared parameter is a `Str` (an Error arrives framed)
    let callback = mask_callback(1 << 32);
    call_mask_callback(
        callback,
        &format!(r#"{{"a":[{{"r":1}}]}},{{"hdl":{}}}"#, error.value),
    );
    let seen = seen_calls();
    assert!(
        seen[0].0.contains(r#"{"v":"\u0001Error\u0001boom"#),
        "{}",
        seen[0].0
    );
    assert!(seen[0].1.is_empty());
}

#[test]
fn graph_mask_method_variant_counts_the_receiver_as_parameter_zero() {
    use crate::host::*;
    let source = std::ffi::CString::new(MASK_BUNDLE).unwrap();
    assert_eq!(thaw_tjs_register(c"mk".as_ptr(), source.as_ptr()), 1);
    // A method has the receiver as declared parameter 0 (wire item 0), so bit 1 is the first argument.
    let method = |mask: u64| {
        let made = thaw_tjs_register_native_method_callback_graph(
            mask_adapter as *const _,
            std::ptr::null(),
            mask,
            2,
            0,
            std::ptr::null(),
            0,
        );
        assert!(made.error.is_null() && made.value > 0);
        made.value as u64
    };
    call_mask_callback(method(1 << 1), r#"{"a":[{"v":null}]}"#);
    let seen = seen_calls();
    assert!(
        seen[0].0.contains(r#""a":[{"u":1},{"r":1}]"#),
        "{}",
        seen[0].0
    );
    assert_eq!(seen[0].1, ["null"]);
    // bit 0 is the receiver: `this` (undefined here) becomes the lease, the argument stays inline
    call_mask_callback(method(1 << 0), r#"{"a":[{"v":null}]}"#);
    let seen = seen_calls();
    assert!(
        seen[0].0.contains(r#""a":[{"r":1},{"v":null}]"#),
        "{}",
        seen[0].0
    );
    assert_eq!(seen[0].1, ["undefined"]);
}

#[test]
fn graph_mask_pads_missing_masked_argument() {
    use crate::host::*;
    let source = std::ffi::CString::new(MASK_BUNDLE).unwrap();
    assert_eq!(thaw_tjs_register(c"mk".as_ptr(), source.as_ptr()), 1);
    // two declared parameters, only the second is a JsValue; the caller passes one argument (`cb(err)`)
    let made = thaw_tjs_register_native_callback_graph(
        mask_adapter as *const _,
        std::ptr::null(),
        1 << 1,
        2,
        0,
        std::ptr::null(),
        0,
    );
    assert!(made.error.is_null() && made.value > 0);
    call_mask_callback(made.value as u64, r#"{"a":[{"v":"x"}]}"#);
    let seen = seen_calls();
    assert!(
        seen[0].0.contains(r#""a":[{"u":1},{"v":"x"},{"r":1}]"#),
        "{}",
        seen[0].0
    );
    assert_eq!(seen[0].1, ["undefined"]);
}

#[test]
fn exact_calls_return_a_returned_promise_as_it_is() {
    use crate::host::*;
    let source = std::ffi::CString::new(GRAPH_BUNDLE.replace("gr/", "pr/")).unwrap();
    assert_eq!(thaw_tjs_register(c"pr".as_ptr(), source.as_ptr()), 1);
    let wire = c"{\"root\":{\"r\":0},\"nodes\":[{\"a\":[]}]}";
    let none: [u64; 1] = [0];
    let function = thaw_tjs_get_global(std::ffi::CString::new("pr::later").unwrap().as_ptr());
    let result = unsafe {
        thaw_tjs_call_handle_mixed_exact_consuming_result(
            function as u64,
            wire.as_ptr(),
            none.as_ptr().cast::<u8>(),
        )
    };
    let text = unsafe { std::ffi::CStr::from_ptr(thaw_tjs_handle_to_string(result.value)) }
        .to_str()
        .unwrap()
        .to_string();
    assert_eq!(text, "[object Promise]");
}

#[test]
fn class_method_promise_results_are_awaited_when_the_flag_is_set() {
    use std::ffi::{CStr, CString};
    let bundle = r#"module.exports = (function(require){
var __thaw_bundle_factories = { "tj/index.js": function(module, exports, require) {
  setTimeout(function () {}, 60000);
  function Svc() {}
  Svc.prototype.run = async function (n) { await new Promise(function (r) { setTimeout(r, 1); }); return n * 2; };
  Svc.prototype.fail = async function () { throw new TypeError('nope'); };
  exports.Svc = Svc;
}, };
var __thaw_bundle_require_maps = { "tj/index.js": {}, };
var __thaw_bundle_entry_key = "tj/index.js";
})(globalThis.require);"#;
    let (name, source) = (CString::new("tj").unwrap(), CString::new(bundle).unwrap());
    assert_eq!(
        crate::host::thaw_tjs_register(name.as_ptr(), source.as_ptr()),
        1
    );
    // flags: bit 0 = handle id result, bit 1 = await a Promise result
    let call = |symbol: &str, args: &str, receiver: i64, flags: u8| -> Result<String, String> {
        let (symbol, args) = (CString::new(symbol).unwrap(), CString::new(args).unwrap());
        let result =
            crate::host::thaw_tjs_class_call(symbol.as_ptr(), args.as_ptr(), receiver, flags);
        // SAFETY: both strings come from `thaw_tjs_class_call` and are freed exactly once.
        unsafe {
            if result.value.is_null() {
                let error = CStr::from_ptr(result.error).to_str().unwrap().to_string();
                crate::host::thaw_tjs_free(result.error);
                Err(error)
            } else {
                let value = CStr::from_ptr(result.value).to_str().unwrap().to_string();
                crate::host::thaw_tjs_free(result.value);
                Ok(value)
            }
        }
    };
    let id: i64 = call("$new$tj::Svc$arity0", "[]", 0, 1)
        .unwrap()
        .parse()
        .unwrap();
    let started = std::time::Instant::now();
    assert_eq!(
        call("$method$tj::Svc$run$overload0$arity1", "[21]", id, 2),
        Ok("42".into())
    );
    assert!(started.elapsed() < std::time::Duration::from_secs(5));
    assert!(call("$method$tj::Svc$fail$overload0$arity0", "[]", id, 2)
        .unwrap_err()
        .contains("nope"));
}

#[test]
fn typed_call_awaits_its_own_promise_without_draining_the_idle_loop() {
    use crate::host::thaw_tjs_register;
    use std::ffi::CString;
    // A pending 60 s timer must not delay the call: only the awaited promise's 1 ms timer runs.
    let bundle = r#"module.exports = (function(require){
var __thaw_bundle_factories = { "aw/index.js": function(module, exports, require) {
  setTimeout(function () {}, 60000);
  exports.f = async function (n) { await new Promise(function (r) { setTimeout(r, 1); }); return n + 1; };
  exports.bad = async function () { throw new TypeError('nope'); };
}, };
var __thaw_bundle_require_maps = { "aw/index.js": {}, };
var __thaw_bundle_entry_key = "aw/index.js";
})(globalThis.require);"#;
    let (name, source) = (CString::new("aw").unwrap(), CString::new(bundle).unwrap());
    assert_eq!(thaw_tjs_register(name.as_ptr(), source.as_ptr()), 1);
    let started = std::time::Instant::now();
    assert_eq!(typed_call("aw::f", "[2]"), Ok("3".into()));
    assert!(started.elapsed() < std::time::Duration::from_secs(5));
    assert!(typed_call("aw::bad", "[]").unwrap_err().contains("nope"));
}

#[test]
fn node_builtin_script_is_scanned_and_run_as_a_one_module_bundle() {
    let script = "module.exports = { twice: function (n) { return n * 2; } };";
    assert!(crate::scan::scan_bundle(script).is_err()); // a plain script is not a registry bundle
    let wrapped = crate::scan::script_as_bundle(script);
    assert!(crate::scan::scan_bundle(&wrapped).unwrap().is_clean());
    let mut p = crate::host::Package::load(&wrapped).expect("loads");
    assert_eq!(
        p.call("twice", &[crate::host::Native::Number(21.0)]).ok(),
        Some(crate::host::Native::Number(42.0))
    );
    // a registry bundle passes through unchanged
    let registry = "module.exports = (function(require){ var __thaw_bundle_entry_key = \"a\"; var __thaw_bundle_factories = { \"a\": function(module){ module.exports = 1; } }; var __thaw_bundle_require_maps = { \"a\": {} }; })(globalThis.require);";
    assert_eq!(crate::scan::script_as_bundle(registry), registry);
}

/// The JS string literal of a native bundle payload (`{main, modules}` JSON), as registry renders it.
fn native_payload_literal(main: &str, modules: serde_json::Value) -> String {
    let payload = serde_json::json!({ "main": main, "modules": modules }).to_string();
    let mut literal = String::new();
    crate::builtins::json_quote(&payload, &mut literal);
    literal
}

// The pure native bundle an ESM-only package renders (thaw-registry registry/bundle/render.rs,
// `render_native_esm_bundle`): no `__thaw_bundle_factories`, the loader reads it through `native_payload`.
#[test]
fn pure_native_bundle_scans_clean_through_script_as_bundle() {
    let literal = native_payload_literal(
        "m/index.mjs",
        serde_json::json!([{
            "key": "m/index.mjs",
            "source": "export const x = 1;\nexport function f() { return x; }\n",
            "imports": {}
        }]),
    );
    let src = format!(
        "module.exports = (function() {{\nvar entry = globalThis.__thaw_register_native_bundle({literal});\n\
         var exports = globalThis.__thaw_bundle_exports || (globalThis.__thaw_bundle_exports = {{}});\n\
         globalThis.__thaw_module_ready = entry().then(function(namespace) {{ module.exports = namespace; exports[\"m/index.mjs\"] = namespace; return namespace; }});\n\
         return {{}};\n}})();\n"
    );
    assert!(matches!(crate::esm::native_payload(&src), Some((_, true))));
    let report = crate::scan::scan_bundle(&crate::scan::script_as_bundle(&src)).expect("scans");
    assert!(report.is_clean(), "blockers: {:?}", report.blockers);
    assert_eq!(&*crate::scan::script_as_bundle(&src), src.as_str());
}

// A script that merely contains a native registration next to other user code is not the loader's pure
// shape: it stays a plain script, and the scan keeps refusing the registration call.
#[test]
fn mixed_native_registration_beside_user_code_still_blocks_the_scan() {
    let literal = native_payload_literal(
        "m/index.mjs",
        serde_json::json!([{ "key": "m/index.mjs", "source": "export const x = 1;\n", "imports": {} }]),
    );
    let src = format!(
        "var userCode = 1;\nmodule.exports = (function() {{ var entry = globalThis.__thaw_register_native_bundle({literal}); return {{}}; }})();\n"
    );
    let report = crate::scan::scan_bundle(&crate::scan::script_as_bundle(&src)).expect("scans");
    assert!(!report.is_clean());
    assert!(
        report
            .blockers
            .contains_key("builtin:globalThis.__thaw_register_native_bundle"),
        "blockers: {:?}",
        report.blockers
    );
}

#[test]
fn error_subclasses_inherit_from_error_and_native_error_tokens_keep_their_message() {
    let src =
        "console.log(Object.getPrototypeOf(TypeError) === Error, Error.isPrototypeOf(RangeError));";
    assert_eq!(one(src), "true true");
    let mut it = crate::Interp::new();
    let ctl = crate::host::tagged_error(&mut it, "\u{1}RangeError\u{1}\u{1e}E1:3:-:abc");
    let crate::Ctl::Throw(error) = ctl else {
        panic!("expected a throw")
    };
    let got = it.get(&error, "message").unwrap();
    assert_eq!(&*it.to_str(&got), "abc");
    let got = it.get(&error, "name").unwrap();
    assert_eq!(&*it.to_str(&got), "RangeError");
}

#[test]
fn tagged_error_keeps_bag_key_order_with_code_after_errno() {
    let mut it = crate::Interp::new();
    let frame = "\u{1}Error\u{1}\u{1e}E1:1:-:m\u{3}ENOENT\u{5}{\"errno\":-2,\"code\":\"ENOENT\",\"syscall\":\"s\"}";
    let crate::Ctl::Throw(error) = crate::host::tagged_error(&mut it, frame) else {
        panic!("expected a throw")
    };
    let global = crate::Value::Object(it.global_object.clone());
    it.set(&global, "e", error).unwrap();
    let keys = it.run("Object.keys(e).join()").unwrap();
    assert_eq!(&*it.to_str(&keys), "errno,code,syscall");
    // a frame with a code but no bag still gets `code`
    let crate::Ctl::Throw(error) = crate::host::tagged_error(&mut it, "\u{1}Error\u{1}m\u{3}X")
    else {
        panic!("expected a throw")
    };
    it.set(&global, "e", error).unwrap();
    let keys = it.run("Object.keys(e).join()").unwrap();
    assert_eq!(&*it.to_str(&keys), "code");
}

#[test]
fn os_network_interfaces_are_grouped_by_name_with_real_addresses() {
    let src = "var all = JSON.parse(__thaw_os_network_interfaces()); var names = Object.keys(all);\
               console.log(names.length > 0, names.every(function (n) { return all[n].every(function (a) { return typeof a.address === 'string' && (a.family === 'IPv4' || a.family === 'IPv6') && typeof a.internal === 'boolean'; }); }));";
    assert_eq!(one(src), "true true");
}

#[test]
fn registering_the_same_closure_identity_twice_returns_one_callback_id() {
    use crate::host::{thaw_tjs_callback_identity, thaw_tjs_register_callback};
    let identity = 0x1000 as *const std::ffi::c_void;
    thaw_tjs_callback_identity(identity);
    let first = thaw_tjs_register_callback(sum_adapter as *const _, 0x10 as *const _, 3);
    // a different wrapper (adapter and context) of the same closure
    thaw_tjs_callback_identity(identity);
    let second = thaw_tjs_register_callback(throwing_adapter as *const _, 0x20 as *const _, 3);
    assert_eq!(first, second);
    thaw_tjs_callback_identity(0x2000 as *const _);
    assert_ne!(
        first,
        thaw_tjs_register_callback(sum_adapter as *const _, 0x30 as *const _, 3)
    );
}

#[test]
fn a_plain_string_token_stays_a_string_where_a_bare_framed_string_becomes_an_error() {
    use crate::host::Native;
    let mut it = crate::Interp::new();
    let frame = "\u{1}Error\u{1}boom";
    let token = Native::Object(vec![("__thaw_tjs_str__".into(), Native::Str(frame.into()))]);
    assert!(matches!(crate::host::to_value(&mut it, &token), Value::Str(s) if &*s == frame));
    assert!(matches!(
        crate::host::to_value(&mut it, &Native::Str(frame.into())),
        Value::Object(_)
    ));
}

#[test]
fn a_regexp_marker_argument_becomes_a_real_regexp() {
    use crate::host::Native;
    let mut it = crate::Interp::new();
    let marker = Native::Object(vec![(
        "__thaw_regexp__".into(),
        Native::Object(vec![
            ("source".into(), Native::Str("b+".into())),
            ("flags".into(), Native::Str("i".into())),
        ]),
    )]);
    let value = crate::host::to_value(&mut it, &marker);
    let got = it.get(&value, "source").unwrap();
    assert_eq!(&*it.to_str(&got), "b+");
    let got = it.get(&value, "flags").unwrap();
    assert_eq!(&*it.to_str(&got), "i");
}

#[test]
fn a_shared_date_on_the_args_wire_arrives_as_one_date() {
    use crate::host::Native;
    let mut it = Interp::new();
    // the same Date object is `id` 1 twice; a distinct equal Date is `id` 2
    let wire = r#"[{"__thaw_tjs_date__":1234,"__thaw_tjs_id__":1},{"__thaw_tjs_date__":1234,"__thaw_tjs_id__":1},{"__thaw_tjs_date__":1234,"__thaw_tjs_id__":2}]"#;
    let Native::Array(items) = Native::from_json(wire).unwrap() else {
        panic!("args wire is an array")
    };
    let values = crate::host::to_values(&mut it, &items);
    assert!(
        matches!((&values[0], &values[1]), (Value::Object(a), Value::Object(b)) if Rc::ptr_eq(a, b))
    );
    assert!(
        matches!((&values[0], &values[2]), (Value::Object(a), Value::Object(b)) if !Rc::ptr_eq(a, b))
    );
    let time = it
        .get(&values[0], "getTime")
        .and_then(|f| it.call(&f, &values[0], &[]));
    assert!(matches!(time, Ok(Value::Number(n)) if n == 1234.0));
}

#[test]
fn async_generator_return_runs_finally() {
    let mut it = Interp::new();
    it.run(
        "async function* g(){ try{ yield 1; yield 2; } finally { console.log('cleanup'); } }\n\
         const it = g(); it.next().then(() => it.return()).then(r => console.log(JSON.stringify(r)));",
    )
    .ok()
    .unwrap();
    it.run_event_loop().ok().unwrap();
    assert_eq!(it.out, vec!["cleanup", "{\"done\":true}"]);
}

#[test]
fn for_await_break_runs_async_generator_finally() {
    let mut it = Interp::new();
    it.run(
        "async function* gen(){ try { yield 1; yield 2; yield 3; } finally { console.log('cleanup'); } }\n\
         (async function () { for await (const v of gen()) { console.log('x', v); if (v === 2) break; } console.log('after'); })();",
    )
    .ok()
    .unwrap();
    it.run_event_loop().ok().unwrap();
    assert_eq!(it.out, vec!["x 1", "x 2", "cleanup", "after"]);
}

#[test]
fn new_function_for_await_break_runs_finally() {
    let mut it = Interp::new();
    it.run(
        "const gen = new Function('return (async function* () { try { yield 1; yield 2; yield 3; } finally { console.log(\"cleanup\"); } })()')();\n\
         (async function main() { for await (const x of gen) { console.log('x', x); if (x === 2) break; } console.log('after break'); })();",
    )
    .ok()
    .unwrap();
    it.run_event_loop().ok().unwrap();
    assert_eq!(it.out, vec!["x 1", "x 2", "cleanup", "after break"]);
}

/// An async iterator step as compiled `for await` runs it: begin it (the step Promise), then settle that Promise.
fn async_step(iter: u64, mode: u8) -> crate::host::ExactResult {
    use crate::host::{thaw_tjs_iterator_step_exact_result, thaw_tjs_resolve_handle_handle_result};
    let none = std::ffi::CString::new("").unwrap();
    let begun = thaw_tjs_iterator_step_exact_result(iter, mode + 6, none.as_ptr());
    if begun.error.is_null() && begun.exception_handle == 0 {
        let settled = thaw_tjs_resolve_handle_handle_result(begun.value);
        assert!(settled.error.is_null(), "async step did not settle");
    }
    begun
}

#[test]
fn hosted_new_function_async_iterator_return_runs_finally() {
    use crate::host::{
        thaw_tjs_get_global, thaw_tjs_load_script, thaw_tjs_to_async_iterator_exact_result,
    };
    use std::ffi::CString;
    let src = CString::new(
        "globalThis.cleaned = false; globalThis.gen = new Function('return (async function* () { try { yield 1; yield 2; yield 3; } finally { globalThis.cleaned = true; } })()')();",
    )
    .unwrap();
    assert_eq!(thaw_tjs_load_script(src.as_ptr()), 1);
    let name = CString::new("gen").unwrap();
    let src_handle = thaw_tjs_get_global(name.as_ptr());
    assert!(src_handle > 0);
    let acquired = thaw_tjs_to_async_iterator_exact_result(src_handle as u64);
    assert!(acquired.error.is_null() && acquired.exception_handle == 0);
    let iter = acquired.value;
    let n1 = async_step(iter, 6);
    assert!(n1.error.is_null() && n1.exception_handle == 0);
    let n2 = async_step(iter, 6);
    assert!(n2.error.is_null() && n2.exception_handle == 0);
    let ret = async_step(iter, 7);
    assert!(ret.error.is_null() && ret.exception_handle == 0);
    let probe = CString::new("if (!globalThis.cleaned) throw new Error('no cleanup');").unwrap();
    assert_eq!(thaw_tjs_load_script(probe.as_ptr()), 1);
}

#[test]
fn host_realm_streams_console_output_from_a_closed_new_function_generator() {
    use crate::host::{
        default_realm, thaw_tjs_get_global, thaw_tjs_load_script,
        thaw_tjs_to_async_iterator_exact_result, with_package,
    };
    use std::ffi::CString;
    // the node-compat case: `finally` logs with console.log, the close is the for-await break
    let src = CString::new(
        "globalThis.gen = new Function('return (async function* () { try { yield 1; yield 2; yield 3; } finally { console.log(\"cleanup\"); } })()')();",
    )
    .unwrap();
    assert_eq!(thaw_tjs_load_script(src.as_ptr()), 1);
    let name = CString::new("gen").unwrap();
    let acquired =
        thaw_tjs_to_async_iterator_exact_result(thaw_tjs_get_global(name.as_ptr()) as u64);
    let iter = acquired.value;
    async_step(iter, 6);
    async_step(iter, 6);
    let ret = async_step(iter, 7);
    assert!(ret.error.is_null() && ret.exception_handle == 0);
    // the compiled program never drains `Interp::out`, so the host realm must print as it goes
    let (streamed, buffered) = with_package(default_realm(), |p| {
        Ok((p.interp().rt.stream, p.interp().out.clone()))
    })
    .unwrap();
    assert!(streamed);
    assert!(buffered.is_empty(), "{buffered:?}");
}

#[test]
fn hosted_async_step_return_runs_generator_finally() {
    use crate::host::{thaw_tjs_get_global, thaw_tjs_load_script};
    use std::ffi::CString;
    let src = CString::new(
        "globalThis.cleaned = false; globalThis.gen = (async function* () { try { yield 1; yield 2; yield 3; } finally { globalThis.cleaned = true; } })();",
    )
    .unwrap();
    assert_eq!(thaw_tjs_load_script(src.as_ptr()), 1);
    let name = CString::new("gen").unwrap();
    let iter = thaw_tjs_get_global(name.as_ptr());
    assert!(iter > 0);
    // mode 6 = async next, mode 7 = async return (the compiled for-await break close)
    let next = async_step(iter as u64, 6);
    assert!(next.error.is_null() && next.exception_handle == 0);
    let ret = async_step(iter as u64, 7);
    assert!(ret.error.is_null() && ret.exception_handle == 0);
    // thaw_tjs_load_script returns 0 when the probe throws
    let probe = CString::new("if (!globalThis.cleaned) throw new Error('no cleanup');").unwrap();
    assert_eq!(thaw_tjs_load_script(probe.as_ptr()), 1);
}

#[test]
fn get_prototype_of_runs_the_proxy_trap() {
    assert_eq!(
        one("try { Object.getPrototypeOf(new Proxy({}, { getPrototypeOf() { throw new Error('trap'); } })); console.log('accepted'); } catch (e) { console.log(e.message); }"),
        "trap"
    );
    assert_eq!(
        one("console.log(Object.getPrototypeOf(new Proxy({}, {})) === Object.prototype, Reflect.getPrototypeOf(new Proxy({}, { getPrototypeOf() { return null; } })))"),
        "true null"
    );
}

#[test]
fn timer_handle_ref_methods_scan_clean_and_run() {
    let timers = MINI.replace(
        "exports.VERSION = '1.0';",
        "exports.VERSION = '1.0'; exports.t = function () { var t = setTimeout(function () {}, 1); t.unref(); return t.hasRef(); };",
    );
    let clean = crate::scan::scan_bundle(&timers).ok().unwrap();
    assert!(clean.is_clean(), "{:?}", clean.blockers);
    assert_eq!(
        one("const t = setTimeout(() => console.log('never'), 50); console.log(t.unref() === t, t.hasRef());"),
        "true false"
    );
}

// Recorded from node v22.23.1: a cleared/fired Timeout keeps its ref state (true unless unref'd),
// a cleared/fired Immediate reports false.
#[test]
fn cleared_timer_has_ref_matches_node22() {
    assert_eq!(
        one("const t = setTimeout(() => {}, 1000); clearTimeout(t); console.log(t.hasRef());"),
        "true"
    );
    assert_eq!(
        one("const t = setTimeout(() => {}, 1000); t.unref(); clearTimeout(t); console.log(t.hasRef());"),
        "false"
    );
    assert_eq!(
        one("const t = setTimeout(() => {}, 1000); clearTimeout(t); t.ref(); console.log(t.hasRef());"),
        "true"
    );
    assert_eq!(
        one("const i = setInterval(() => {}, 1000); clearInterval(i); console.log(i.hasRef());"),
        "true"
    );
    assert_eq!(
        one("const i = setImmediate(() => {}); clearImmediate(i); console.log(i.hasRef());"),
        "false"
    );
    assert_eq!(
        one("const i = setImmediate(() => {}); i.unref(); clearImmediate(i); console.log(i.hasRef());"),
        "false"
    );
}

#[test]
fn timeout_to_primitive_is_the_timer_id_and_immediate_has_none() {
    assert_eq!(
        one("const t = setTimeout(() => {}, 50); const i = setInterval(() => {}, 50); const m = setImmediate(() => {}); \
             console.log(typeof t[Symbol.toPrimitive], typeof i[Symbol.toPrimitive], typeof m[Symbol.toPrimitive]); \
             console.log(t[Symbol.toPrimitive]() === +t, typeof +t, String(t) === String(+t), `${i}` === String(+i)); \
             clearTimeout(t); clearInterval(i); clearImmediate(m);"),
        "function function undefined|true number true true"
    );
}

#[test]
fn timeout_to_primitive_id_clears_the_timer_and_dispose_clears_it() {
    assert_eq!(
        one("const t = setTimeout(() => console.log('never'), 20); clearTimeout(String(t)); \
             const u = setTimeout(() => console.log('never'), 20); clearTimeout(+u + ''); \
             const v = setTimeout(() => console.log('never'), 20); v[Symbol.dispose](); \
             const m = setImmediate(() => console.log('never')); m[Symbol.dispose](); \
             console.log(typeof Symbol.dispose, typeof v[Symbol.dispose], typeof m[Symbol.dispose]);"),
        "symbol function function"
    );
}

#[test]
fn webassembly_stub_is_typeof_safe_and_scan_leaves_real_use_to_the_routing_gate() {
    // the scan no longer blocks a real WebAssembly use: the build selects the `wasm` feature from the routed bundles
    assert_eq!(
        one("console.log(typeof WebAssembly, typeof WebAssembly.compile)"),
        "object function"
    );
    let probe = MINI.replace(
        "exports.VERSION = '1.0';",
        "exports.VERSION = '1.0'; exports.has = function () { return typeof WebAssembly !== 'undefined'; };",
    );
    assert!(crate::scan::scan_bundle(&probe).ok().unwrap().is_clean());
    let use_it = MINI.replace(
        "exports.VERSION = '1.0';",
        "exports.VERSION = '1.0'; exports.run = function (x) { return WebAssembly.instantiate(x); };",
    );
    let used = crate::scan::scan_bundle(&use_it).ok().unwrap();
    assert!(used.is_clean(), "{:?}", used.blockers);
}

#[test]
fn dns_host_resolves_localhost_and_scan_accepts_it() {
    let lookup = one("const r = JSON.parse(__thaw_dns_lookup('localhost')); console.log(r.ok, r.addresses.length > 0);");
    assert_eq!(lookup, "true true");
    let dns = MINI.replace(
        "exports.VERSION = '1.0';",
        "exports.VERSION = '1.0'; exports.lookup = function (h) { return __thaw_dns_lookup_start(h); }; exports.servers = function () { return __thaw_dns_default_servers(); }; exports.query = function (n) { return __thaw_dns_query_start(n, 'A', '[]', 100, 1); };",
    );
    assert!(crate::scan::scan_bundle(&dns).ok().unwrap().is_clean());
}

#[test]
fn message_channel_delivers_a_structured_clone_and_rejects_functions() {
    let mut it = Interp::new();
    it.run(
        "const ch = new MessageChannel(); ch.port1.onmessage = (e) => { console.log(JSON.stringify(e.data)); ch.port1.close(); }; \
         ch.port2.postMessage({ a: [1, 2] }); try { ch.port2.postMessage(() => 1); } catch (e) { console.log(e.name); }",
    )
    .ok()
    .unwrap();
    it.run_event_loop().ok().unwrap();
    assert_eq!(it.out, vec!["DataCloneError", "{\"a\":[1,2]}"]);
    let probe = MINI.replace(
        "exports.VERSION = '1.0';",
        "exports.VERSION = '1.0'; exports.port = function (v) { return globalThis.__thaw_is_message_port(v); };",
    );
    assert!(crate::scan::scan_bundle(&probe).ok().unwrap().is_clean());
}

#[test]
fn async_context_bridge_get_swap_roundtrip() {
    assert_eq!(
        one("const b = __thaw_async_context_bootstrap; console.log(b.get(), b.swap('A'), b.get(), b.swap(undefined), b.get())"),
        "undefined undefined A A undefined"
    );
}

#[test]
fn async_context_follows_promise_reactions_and_await() {
    let src = "const b = __thaw_async_context_bootstrap, log = [];
      b.swap('A');
      Promise.resolve().then(() => log.push('then:' + b.get()));
      queueMicrotask(() => log.push('micro:' + b.get()));
      (async () => { await null; log.push('await:' + b.get()); await new Promise((r) => r()); log.push('await2:' + b.get()); })();
      b.swap('B');
      Promise.resolve().then(() => log.push('thenB:' + b.get()));
      b.swap(undefined);
      Promise.resolve().then(() => log.push('thenU:' + b.get()));
      new Promise((r) => setTimeout(r, 1)).then(() => log.push('late:' + b.get()));
      setTimeout(() => console.log(log.sort().join(',')), 20);";
    assert_eq!(
        run_loop(src),
        "await2:A,await:A,late:undefined,micro:A,then:A,thenB:B,thenU:undefined"
    );
}

#[test]
fn async_context_follows_next_tick() {
    assert_eq!(
        run_loop("const b = __thaw_async_context_bootstrap; b.swap('T'); process.nextTick(() => console.log('t:' + b.get())); b.swap(undefined); process.nextTick(() => console.log('u:' + b.get()));"),
        "t:T|u:undefined"
    );
}

#[test]
fn async_context_follows_timers_and_immediates() {
    // Completion is counted, not timed: a wall-clock timeout can fire before the immediate on a slow build.
    let src = "const b = __thaw_async_context_bootstrap, l = [];
      b.swap('T'); setTimeout(() => { l.push('to:' + b.get()); done(); }, 1);
      let n = 0; const iv = setInterval(() => { l.push('iv:' + b.get()); if (++n === 2) clearInterval(iv); done(); }, 1);
      b.swap('I'); setImmediate(() => { l.push('im:' + b.get()); done(); });
      b.swap(undefined); const after = b.get();
      function done() { if (l.length === 4) console.log(l.sort().join(',') + ' after:' + after); }";
    assert_eq!(run_loop(src), "im:I,iv:T,iv:T,to:T after:undefined");
}

#[test]
fn async_hooks_exports_are_scan_clean_and_present() {
    assert_eq!(
        one("const h = __thaw_async_hooks_exports; console.log(typeof h.AsyncLocalStorage, typeof h.AsyncResource, typeof h.createHook, h.executionAsyncId())"),
        "function function function 1"
    );
    let probe = MINI.replace(
        "exports.VERSION = '1.0';",
        "exports.VERSION = '1.0'; exports.h = globalThis.__thaw_async_hooks_exports;",
    );
    assert!(crate::scan::scan_bundle(&probe).ok().unwrap().is_clean());
}

#[test]
fn als_propagates_through_every_async_boundary() {
    // Completion is counted, not timed: a wall-clock dump timer can fire before the immediate on a slow build.
    // Sorted: Node's timeout/immediate and tick/microtask order differ by CJS/ESM and timing.
    let src = "const { AsyncLocalStorage } = __thaw_async_hooks_exports; const als = new AsyncLocalStorage(); const log = [];
      function done() { if (log.length === 8) console.log(log.slice().sort().join(',')); }
      als.run('A', () => { log.push('sync:' + als.getStore());
        setTimeout(() => { log.push('timeout:' + als.getStore()); done(); }, 1);
        setImmediate(() => { log.push('immediate:' + als.getStore()); done(); });
        process.nextTick(() => { log.push('tick:' + als.getStore()); done(); });
        queueMicrotask(() => { log.push('micro:' + als.getStore()); done(); });
        Promise.resolve().then(() => { log.push('then:' + als.getStore()); done(); });
        (async () => { await new Promise((r) => setTimeout(r, 2)); log.push('await:' + als.getStore()); done(); })(); });
      log.push('outer:' + als.getStore()); done();";
    assert_eq!(
        run_loop(src),
        "await:A,immediate:A,micro:A,outer:undefined,sync:A,then:A,tick:A,timeout:A"
    );
}

#[test]
fn als_follows_awaits_enter_with_exit_and_nesting() {
    let src = "const { AsyncLocalStorage } = __thaw_async_hooks_exports; const als = new AsyncLocalStorage(); const out = [];
      async function work(n) { await null; out.push('w' + n + ':' + als.getStore()); await new Promise((r) => setTimeout(r, 1)); out.push('x' + n + ':' + als.getStore()); }
      (async () => {
        await Promise.all([als.run(1, work, 1), als.run(2, work, 2)]);
        als.enterWith(7); out.push('enter:' + als.getStore());
        out.push('exit:' + als.exit(() => String(als.getStore()))); out.push('after:' + als.getStore());
        setTimeout(() => { out.push('t:' + als.getStore()); console.log(out.join(',')); }, 1);
        als.run(9, () => { out.push('nested:' + als.getStore()); });
      })();";
    assert_eq!(
        run_loop(src),
        "w1:1,w2:2,x1:1,x2:2,enter:7,exit:undefined,after:7,nested:9,t:7"
    );
}

#[test]
fn als_resource_bind_and_disable() {
    let src = "const { AsyncLocalStorage, AsyncResource, createHook } = __thaw_async_hooks_exports; const als = new AsyncLocalStorage(); let r;
      als.run('R', () => { r = new AsyncResource('X'); }); const fn = als.run('B', () => AsyncResource.bind(() => als.getStore()));
      console.log(als.getStore(), r.runInAsyncScope(() => als.getStore()), fn());
      const h = createHook({ init() {} }).enable(); console.log(typeof h.disable); h.disable();
      als.run('A', () => setTimeout(() => console.log('later:' + als.getStore()), 1));
      als.disable(); console.log('now:' + als.getStore());";
    assert_eq!(
        run_loop(src),
        "undefined R B|function|now:undefined|later:undefined"
    );
}

/// node-compat case 'async_hooks createHook reports resources timers and promises' (timer part); Node 22's sequence.
#[test]
fn async_hooks_timeout_resources_follow_node_order() {
    let src = "var A = __thaw_async_hooks_exports, types = new Map(), log = [];
var hook = A.createHook({
  init(id, type) { if (type === 'MyRes' || type === 'Timeout') { types.set(id, type); log.push('init:' + type); } },
  before(id) { var t = types.get(id); if (t) log.push('before:' + t); },
  after(id) { var t = types.get(id); if (t) log.push('after:' + t); },
  destroy(id) { var t = types.get(id); if (t) log.push('destroy:' + t); },
}).enable();
var resource = new A.AsyncResource('MyRes');
resource.runInAsyncScope(function () { log.push('scope ' + (A.executionAsyncId() === resource.asyncId()) + ' ' + (A.triggerAsyncId() === resource.triggerAsyncId())); });
setTimeout(function () { log.push('timeout'); resource.emitDestroy(); }, 10);
setTimeout(function () { hook.disable(); console.log(log.join(',')); }, 40);";
    assert_eq!(
        run_loop(src),
        "init:MyRes,before:MyRes,scope true true,after:MyRes,init:Timeout,init:Timeout,before:Timeout,timeout,after:Timeout,destroy:MyRes,destroy:Timeout,before:Timeout"
    );
}

/// Timers and immediates scheduled while no hook is enabled report no events, even if a hook is enabled and disabled meanwhile.
///
/// The order of a 1 ms timer and a `setImmediate` is not guaranteed (Node documents it as depending on process
/// performance), and the output used to be taken by a 5 ms timer, which on a loaded runner could run before the
/// immediate (`t` instead of `t,i`; it failed in CI twice). The output is now taken from inside the immediate's own
/// follow-up timer, after both callbacks ran, and the two callbacks are compared sorted: only the absence of hook
/// events matters here.
#[test]
fn async_hooks_timers_without_an_enabled_hook_report_nothing() {
    let src = "var A = __thaw_async_hooks_exports, n = [], ran = 0;
var hook = A.createHook({ init(id, type) { n.push(type); }, before() { n.push('b'); }, after() { n.push('a'); }, destroy() { n.push('d'); } });
function done() { if (++ran === 2) setTimeout(function () { console.log(n.slice().sort().join(',')); }, 20); }
setTimeout(function () { n.push('t'); done(); }, 1);
setImmediate(function () { n.push('i'); done(); });
var t2 = setTimeout(function () {}, 1); clearTimeout(t2);
hook.enable(); hook.disable();";
    assert_eq!(run_loop(src), "i,t");
}

/// new Promise(r => r(1)).then: init, resolve, before/after around the reaction. Expected: Node 22.23.1 trace (`node` on the same script).
#[test]
fn async_hooks_promise_ctor_resolve_then() {
    let src = r#"var A = __thaw_async_hooks_exports; var L = function (s) { console.log(s); };
var t = new Map();

var n = function (id) { if (!t.has(id)) t.set(id, t.size + 1); return '#' + t.get(id); };
A.createHook({
  init: function (id, type, trig) { L('init ' + n(id) + ' ' + type + ' trig=' + n(trig)); },
  before: function (id) { L('before ' + n(id)); },
  after: function (id) { L('after ' + n(id)); },
  promiseResolve: function (id) { L('resolve ' + n(id)); },
}).enable();
new Promise(function (r) { r(1); }).then(function () { L('cb'); });"#;
    assert_eq!(
        run_loop(src),
        "init #1 PROMISE trig=#2|resolve #1|init #3 PROMISE trig=#1|before #3|cb|resolve #3|after #3"
    );
}

/// Promise.resolve().then().then(): each then-result is a child of the promise it hangs off. Expected: Node 22.23.1 trace (`node` on the same script).
#[test]
fn async_hooks_promise_then_chain() {
    let src = r#"var A = __thaw_async_hooks_exports; var L = function (s) { console.log(s); };
var t = new Map();

var n = function (id) { if (!t.has(id)) t.set(id, t.size + 1); return '#' + t.get(id); };
A.createHook({
  init: function (id, type, trig) { L('init ' + n(id) + ' ' + type + ' trig=' + n(trig)); },
  before: function (id) { L('before ' + n(id)); },
  after: function (id) { L('after ' + n(id)); },
  promiseResolve: function (id) { L('resolve ' + n(id)); },
}).enable();
Promise.resolve().then(function () { L('a'); }).then(function () { L('b'); });"#;
    assert_eq!(
        run_loop(src),
        "init #1 PROMISE trig=#2|resolve #1|init #3 PROMISE trig=#1|init #4 PROMISE trig=#3|before #3|a|resolve #3|after #3|before #4|b|resolve #4|after #4"
    );
}

/// resolve(thenable): no resolve at the call; the adoption job runs before/after on the promise being resolved. Expected: Node 22.23.1 trace (`node` on the same script).
#[test]
fn async_hooks_promise_thenable_resolve() {
    let src = r#"var A = __thaw_async_hooks_exports; var L = function (s) { console.log(s); };
var t = new Map();

var n = function (id) { if (!t.has(id)) t.set(id, t.size + 1); return '#' + t.get(id); };
A.createHook({
  init: function (id, type, trig) { L('init ' + n(id) + ' ' + type + ' trig=' + n(trig)); },
  before: function (id) { L('before ' + n(id)); },
  after: function (id) { L('after ' + n(id)); },
  promiseResolve: function (id) { L('resolve ' + n(id)); },
}).enable();
new Promise(function (r) { r(Promise.resolve(2)); }).then(function () { L('cb'); });"#;
    assert_eq!(
        run_loop(src),
        "init #1 PROMISE trig=#2|init #3 PROMISE trig=#2|resolve #3|init #4 PROMISE trig=#1|before #1|init #5 PROMISE trig=#3|after #1|before #5|resolve #1|resolve #5|after #5|before #4|cb|resolve #4|after #4"
    );
}

/// a then callback returning a promise: the derived promise adopts it through a thenable job. Expected: Node 22.23.1 trace (`node` on the same script).
#[test]
fn async_hooks_promise_thenable_return() {
    let src = r#"var A = __thaw_async_hooks_exports; var L = function (s) { console.log(s); };
var t = new Map();

var n = function (id) { if (!t.has(id)) t.set(id, t.size + 1); return '#' + t.get(id); };
A.createHook({
  init: function (id, type, trig) { L('init ' + n(id) + ' ' + type + ' trig=' + n(trig)); },
  before: function (id) { L('before ' + n(id)); },
  after: function (id) { L('after ' + n(id)); },
  promiseResolve: function (id) { L('resolve ' + n(id)); },
}).enable();
Promise.resolve(1).then(function () { return Promise.resolve(3); }).then(function (v) { L('cb ' + v); });"#;
    assert_eq!(
        run_loop(src),
        "init #1 PROMISE trig=#2|resolve #1|init #3 PROMISE trig=#1|init #4 PROMISE trig=#3|before #3|init #5 PROMISE trig=#3|resolve #5|after #3|before #3|init #6 PROMISE trig=#5|after #3|before #6|resolve #3|resolve #6|after #6|before #4|cb 3|resolve #4|after #4"
    );
}

/// Promise.reject().catch(): reject fires promiseResolve once, catch is a then-result. Expected: Node 22.23.1 trace (`node` on the same script).
#[test]
fn async_hooks_promise_reject_catch() {
    let src = r#"var A = __thaw_async_hooks_exports; var L = function (s) { console.log(s); };
var t = new Map();

var n = function (id) { if (!t.has(id)) t.set(id, t.size + 1); return '#' + t.get(id); };
A.createHook({
  init: function (id, type, trig) { L('init ' + n(id) + ' ' + type + ' trig=' + n(trig)); },
  before: function (id) { L('before ' + n(id)); },
  after: function (id) { L('after ' + n(id)); },
  promiseResolve: function (id) { L('resolve ' + n(id)); },
}).enable();
Promise.reject(1).catch(function () { L('c'); });"#;
    assert_eq!(
        run_loop(src),
        "init #1 PROMISE trig=#2|resolve #1|init #3 PROMISE trig=#1|before #3|c|resolve #3|after #3"
    );
}

/// settling twice fires promiseResolve once. Expected: Node 22.23.1 trace (`node` on the same script).
#[test]
fn async_hooks_promise_resolve_once() {
    let src = r#"var A = __thaw_async_hooks_exports; var L = function (s) { console.log(s); };
var t = new Map();

var n = function (id) { if (!t.has(id)) t.set(id, t.size + 1); return '#' + t.get(id); };
A.createHook({
  init: function (id, type, trig) { L('init ' + n(id) + ' ' + type + ' trig=' + n(trig)); },
  before: function (id) { L('before ' + n(id)); },
  after: function (id) { L('after ' + n(id)); },
  promiseResolve: function (id) { L('resolve ' + n(id)); },
}).enable();
new Promise(function (r, j) { r(1); r(2); j(3); }).then(function (v) { L('v ' + v); });"#;
    assert_eq!(
        run_loop(src),
        "init #1 PROMISE trig=#2|resolve #1|init #3 PROMISE trig=#1|before #3|v 1|resolve #3|after #3"
    );
}

/// async function with awaits, including a timer inside a later continuation. Expected: Node 22.23.1 trace (`node` on the same script).
#[test]
fn async_hooks_promise_async_fn_awaits() {
    let src = r#"var A = __thaw_async_hooks_exports; var L = function (s) { console.log(s); };
var t = new Map();

var n = function (id) { if (!t.has(id)) t.set(id, t.size + 1); return '#' + t.get(id); };
A.createHook({
  init: function (id, type, trig) { L('init ' + n(id) + ' ' + type + ' trig=' + n(trig)); },
  before: function (id) { L('before ' + n(id)); },
  after: function (id) { L('after ' + n(id)); },
  promiseResolve: function (id) { L('resolve ' + n(id)); },
}).enable();
(async function () { L('a'); await 1; L('b'); await new Promise(function (r) { setTimeout(r, 1); }); L('c'); })();"#;
    assert_eq!(
        run_loop(src),
        "init #1 PROMISE trig=#2|a|init #3 PROMISE trig=#1|resolve #3|init #4 PROMISE trig=#3|before #4|b|init #5 PROMISE trig=#4|init #6 Timeout trig=#4|init #7 PROMISE trig=#5|resolve #4|after #4|before #6|resolve #5|after #6|before #7|c|resolve #1|resolve #7|after #7"
    );
}

/// Promise.all([1, 2]).then(): V8 creates six promises (result, per-element resolve and then, the user then). Expected: Node 22.23.1 trace (`node` on the same script).
#[test]
fn async_hooks_promise_all() {
    let src = r#"var A = __thaw_async_hooks_exports; var L = function (s) { console.log(s); };
var t = new Map();

var n = function (id) { if (!t.has(id)) t.set(id, t.size + 1); return '#' + t.get(id); };
A.createHook({
  init: function (id, type, trig) { L('init ' + n(id) + ' ' + type + ' trig=' + n(trig)); },
  before: function (id) { L('before ' + n(id)); },
  after: function (id) { L('after ' + n(id)); },
  promiseResolve: function (id) { L('resolve ' + n(id)); },
}).enable();
Promise.all([1, 2]).then(function () { L('cb'); });"#;
    assert_eq!(
        run_loop(src),
        "init #1 PROMISE trig=#2|init #3 PROMISE trig=#2|resolve #3|init #4 PROMISE trig=#3|init #5 PROMISE trig=#2|resolve #5|init #6 PROMISE trig=#5|init #7 PROMISE trig=#1|before #4|resolve #4|after #4|before #6|resolve #1|resolve #6|after #6|before #7|cb|resolve #7|after #7"
    );
}

/// allSettled, race and any: init and resolve counts and order match V8. Expected: Node 22.23.1 trace (`node` on the same script).
#[test]
fn async_hooks_promise_combinators_match_v8() {
    let src = r#"var A = __thaw_async_hooks_exports; var L = function (s) { console.log(s); };
var t = new Map();

var n = function (id) { if (!t.has(id)) t.set(id, t.size + 1); return '#' + t.get(id); };
A.createHook({
  init: function (id, type, trig) { L('init ' + n(id) + ' ' + type + ' trig=' + n(trig)); },
  before: function (id) { L('before ' + n(id)); },
  after: function (id) { L('after ' + n(id)); },
  promiseResolve: function (id) { L('resolve ' + n(id)); },
}).enable();
Promise.allSettled([1]).then(function () { L('s'); }); Promise.race([2, 3]).then(function () { L('r'); }); Promise.any([4]).then(function () { L('y'); });"#;
    assert_eq!(
        run_loop(src),
        "init #1 PROMISE trig=#2|init #3 PROMISE trig=#2|resolve #3|init #4 PROMISE trig=#3|init #5 PROMISE trig=#1|init #6 PROMISE trig=#2|init #7 PROMISE trig=#2|resolve #7|init #8 PROMISE trig=#7|init #9 PROMISE trig=#2|resolve #9|init #10 PROMISE trig=#9|init #11 PROMISE trig=#6|init #12 PROMISE trig=#2|init #13 PROMISE trig=#2|resolve #13|init #14 PROMISE trig=#13|init #15 PROMISE trig=#12|before #4|resolve #1|resolve #4|after #4|before #8|resolve #6|resolve #8|after #8|before #10|resolve #10|after #10|before #14|resolve #12|resolve #14|after #14|before #5|s|resolve #5|after #5|before #11|r|resolve #11|after #11|before #15|y|resolve #15|after #15"
    );
}

/// executionAsyncId, triggerAsyncId and executionAsyncResource inside a then callback. Expected: Node 22.23.1 trace (`node` on the same script).
#[test]
fn async_hooks_promise_execution_ids_in_then() {
    let src = r#"var A = __thaw_async_hooks_exports; var L = function (s) { console.log(s); };
var t = new Map();

var n = function (id) { if (!t.has(id)) t.set(id, t.size + 1); return '#' + t.get(id); };
A.createHook({
  init: function (id, type, trig) { L('init ' + n(id) + ' ' + type + ' trig=' + n(trig)); },
  before: function (id) { L('before ' + n(id)); },
  after: function (id) { L('after ' + n(id)); },
  promiseResolve: function (id) { L('resolve ' + n(id)); },
}).enable();
Promise.resolve().then(function () { L('exec ' + n(A.executionAsyncId()) + ' trig ' + n(A.triggerAsyncId()) + ' res ' + Object.prototype.toString.call(A.executionAsyncResource())); });"#;
    assert_eq!(
        run_loop(src),
        "init #1 PROMISE trig=#2|resolve #1|init #3 PROMISE trig=#1|before #3|exec #3 trig #1 res [object Promise]|resolve #3|after #3"
    );
}

/// AsyncLocalStorage store is visible in a then callback while a hook is enabled. Expected: Node 22.23.1 trace (`node` on the same script).
#[test]
fn async_hooks_promise_als_store_survives() {
    let src = r#"var A = __thaw_async_hooks_exports; var L = function (s) { console.log(s); };
var t = new Map();

var n = function (id) { if (!t.has(id)) t.set(id, t.size + 1); return '#' + t.get(id); };
A.createHook({
  init: function (id, type, trig) { L('init ' + n(id) + ' ' + type + ' trig=' + n(trig)); },
  before: function (id) { L('before ' + n(id)); },
  after: function (id) { L('after ' + n(id)); },
  promiseResolve: function (id) { L('resolve ' + n(id)); },
}).enable();
var S = new A.AsyncLocalStorage(); S.run(5, function () { Promise.resolve().then(function () { L('store ' + S.getStore()); }); });"#;
    assert_eq!(
        run_loop(src),
        "init #1 PROMISE trig=#2|resolve #1|init #3 PROMISE trig=#1|before #3|store 5|resolve #3|after #3"
    );
}

/// a hook enabled then disabled: promise work emits no events. Expected: Node 22.23.1 trace (`node` on the same script).
#[test]
fn async_hooks_promise_disabled_hook_reports_nothing() {
    let src = r#"var A = __thaw_async_hooks_exports; var L = function (s) { console.log(s); };
var h = A.createHook({ init: function () { L('init'); } }).enable(); h.disable(); Promise.resolve(1).then(function () { L('cb'); });"#;
    assert_eq!(run_loop(src), "cb");
}

/// Live promises get their destroy at exit (before the `exit` listeners run), counted here, not timed: Node destroys them at GC.
#[test]
fn async_hooks_promise_destroy_flushes_at_exit() {
    let src = "var A = __thaw_async_hooks_exports, inits = 0, destroys = 0;
A.createHook({ init(id, type) { if (type === 'PROMISE') inits++; }, destroy(id) { destroys++; } }).enable();
var p = Promise.resolve(1).then(function () {});
process.on('exit', function () { console.log('inits ' + inits + ' destroys ' + destroys); });";
    assert_eq!(run_loop(src), "inits 2 destroys 2");
}

static HOOK_INITS: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);

/// Counts `init` hook calls from the async_hooks dispatch; the result is ignored.
unsafe extern "C" fn init_hook_adapter(
    _context: *const std::ffi::c_void,
    _args: *const std::ffi::c_char,
) -> *mut std::ffi::c_char {
    HOOK_INITS.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
    thaw_arena::owned_string("null")
}

#[test]
fn async_hooks_create_hook_runs_a_callback_marker_from_a_literal_object() {
    use crate::host::{thaw_tjs_register_callback, Native, Package};
    let init = thaw_tjs_register_callback(init_hook_adapter as *const _, std::ptr::null(), 4);
    let bundle = r#"module.exports = (function(require){
var __thaw_bundle_factories = {
"h/index.js": function(module, exports, require) {
  exports.hook = function (o) {
    var A = __thaw_async_hooks_exports;
    var h = A.createHook(o).enable();
    new A.AsyncResource('X');
    var kind = typeof h.disable;
    h.disable();
    return kind;
  };
},
};
var __thaw_bundle_require_maps = { "h/index.js": {}, };
var __thaw_bundle_entry_key = "h/index.js";
})(globalThis.require);"#;
    let mut p = Package::load(bundle).expect("loads");
    // the object literal's `init` arrives as a callback marker, the same wire shape the compiled side sends
    let options = Native::Object(vec![("init".into(), callback_marker(init))]);
    assert_eq!(
        p.call("hook", &[options]).ok(),
        Some(Native::Str("function".into()))
    );
    assert!(HOOK_INITS.load(std::sync::atomic::Ordering::SeqCst) >= 1);
}

#[test]
fn vm_run_ids_are_unique_across_realms() {
    let mut a = Interp::new();
    let mut b = Interp::new();
    let fa = a
        .run("(function(){ return function(){ return 'A'; }; })")
        .unwrap();
    let fb = b
        .run("(function(){ return function(){ return 'B'; }; })")
        .unwrap();
    let _ = b.call(&fb, &Value::Undefined, &[]).unwrap();
    let ia = b.call(&fa, &Value::Undefined, &[]).unwrap();
    let ra = b.call(&ia, &Value::Undefined, &[]).unwrap();
    assert_eq!(b.to_str(&ra).to_string(), "A");
}

#[test]
fn vm_create_and_free_contexts() {
    assert_eq!(
        one("const a = __thaw_vm_create(), b = __thaw_vm_create(); console.log(typeof a, a !== b); __thaw_vm_free(a); __thaw_vm_free(a);"),
        "number true"
    );
}

#[test]
fn vm_many_contexts_are_cheap_enough() {
    let t = std::time::Instant::now();
    one("for (let i = 0; i < 40; i++) { const id = __thaw_vm_create(); __thaw_vm_run(id, '1', 'f', 0, undefined, undefined); __thaw_vm_free(id); }");
    assert!(t.elapsed().as_secs() < 60, "{:?}", t.elapsed());
}

#[test]
fn vm_run_in_sub_realm_isolates_intrinsics_and_persists_declarations() {
    let src = "const id = __thaw_vm_create();
      __thaw_vm_run(id, 'var x = 10; let y = 20; const z = 30; function g() { return x + y + z; }', 'f', 0, undefined, undefined);
      const r = __thaw_vm_run(id, 'g() + typeof y + typeof process + typeof require', 'f', 0, undefined, undefined);
      __thaw_vm_run(id, 'Object.prototype.leak = 1', 'f', 0, undefined, undefined);
      const arr = __thaw_vm_run(id, '[1, 2]', 'f', 0, undefined, undefined);
      let err; try { __thaw_vm_run(id, 'nope + 1', 'f', 0, undefined, undefined); } catch (e) { err = e; }
      console.log(r, typeof ({}).leak, __thaw_vm_run(id, 'typeof Object.prototype.leak', 'f', 0), arr instanceof Array, Array.isArray(arr), err.name, err instanceof ReferenceError, __thaw_vm_run(-1, '1 + 1', 'f', 0));";
    assert_eq!(
        one(src),
        "60numberundefinedundefined undefined number false true ReferenceError false 2"
    );
}

#[test]
fn vm_realm_has_only_ecma_globals() {
    assert_eq!(one("const id = __thaw_vm_create(); console.log(__thaw_vm_run(id, 'JSON.stringify([Math.max(1,3), typeof Promise, typeof console, typeof WebAssembly, typeof setTimeout, typeof process, this === globalThis])', 'f', 0, undefined, undefined));"),
        "[3,\"function\",\"object\",\"object\",\"undefined\",\"undefined\",true]");
}

#[test]
fn vm_sandbox_mirroring_matches_node() {
    let src = include_str!("../../thaw-registry/src/registry/builtins/system/vm_context.js").to_string() + "
      const ctx = createContext({ a: 1, out: [] });
      runInContext('var x = 10; let y = 20; const z = 30; function g() { return x + y + z; } out.push(g())', ctx);
      console.log(runInContext('g() + a + typeof y', ctx), ctx.x, typeof ctx.y, typeof ctx.g, JSON.stringify(ctx.out));
      console.log(runInNewContext('value * 2', { value: 21 }), runInNewContext('typeof process + typeof require'));
      runInNewContext('Object.prototype.leak = 1'); console.log(typeof ({}).leak, runInNewContext('typeof Object.prototype.leak'));
      const c2 = createContext({}); runInContext('n = (typeof n === \"number\" ? n : 0) + 1', c2); runInContext('n = (typeof n === \"number\" ? n : 0) + 1', c2); console.log(c2.n);
      const c3 = createContext({ a: 1 }); runInContext('a = 5; var v = 1; let l = 2; w = 3', c3); console.log(c3.a, c3.v, c3.l, c3.w, runInContext('l', c3));
      const c4 = createContext({ k: 1 }); runInContext('var k = 7; function f() { return k }', c4); c4.k = 9; console.log(c4.k, runInContext('f()', c4));
      const c6 = createContext({}); runInContext('var cnt = 0; function inc() { return ++cnt }', c6); runInContext('inc(); inc()', c6); console.log(c6.cnt, runInContext('cnt', c6)); c6.cnt = 10; console.log(runInContext('inc()', c6), c6.cnt);
      let e; try { runInContext('var ev = 1; throw new Error(\"boom\")', c6); } catch (x) { e = x } console.log(e.message, c6.ev, e instanceof Error);";
    assert_eq!(
        one(&src),
        "61number 10 undefined function [60]|42 undefinedundefined|undefined undefined|2|5 1 undefined 3 2|9 9|2 2|11 11|boom 1 false"
    );
}

#[test]
fn vm_global_this_reads_and_writes_sandbox() {
    let src = include_str!("../../thaw-registry/src/registry/builtins/system/vm_context.js").to_string() + "
      const sb = { value: 1 }; runInNewContext('globalThis.value = 5; var seen = value; this.zz = value + 1', sb); console.log(sb.value, sb.seen, sb.zz);
      console.log(runInNewContext('globalThis.value + this.value', { value: 3 }));
      const s2 = { arr: [1, 2], fn: (n) => n + 1 };
      const r = runInNewContext('globalThis.q = fn(arr.length); [typeof console, typeof setTimeout, typeof JSON, typeof Promise, [] instanceof Array, q]', s2);
      console.log(JSON.stringify(r), s2.q, r instanceof Array, Array.isArray(r), runInNewContext('this === globalThis'));";
    assert_eq!(
        one(&src),
        "5 5 6|6|[\"object\",\"undefined\",\"object\",\"function\",true,3] 3 false true true"
    );
}

#[test]
fn vm_timeout_interrupts_runaway_scripts() {
    let t = std::time::Instant::now();
    let src = include_str!("../../thaw-registry/src/registry/builtins/system/vm_context.js").to_string() + "
      const c = createContext({});
      try { runInContext('while (true) {}', c, { timeout: 30 }); } catch (e) { console.log(e.code, e.message); }
      console.log(runInContext('1 + 1', c));
      try { runInNewContext('for (;;) {}', {}, { timeout: 20 }); } catch (e) { console.log(e.code, e instanceof Error); }
      try { runInNewContext('nope + 1'); } catch (e) { console.log(e.name, e.message, e instanceof ReferenceError); }
      try { runInContext('do {} while (true)', c, { timeout: 15 }); } catch (e) { console.log(e.code, e.message); }
      const sb = createContext({});
      try { runInContext('try { while(true){} } catch (e) { caught = true }', sb, { timeout: 25 }); } catch (e) { console.log(e.code, sb.caught); }
      try { runInThisContext('while(true){}', { timeout: 30 }); } catch (e) { console.log(e.code, e.message); }
      console.log(runInContext('let n = 0; for (let i = 0; i < 1000; i++) n += i; n', sb, { timeout: 1000 }), runInThisContext('1+2'));";
    assert_eq!(
        one(&src),
        "ERR_SCRIPT_EXECUTION_TIMEOUT Script execution timed out after 30ms|2|ERR_SCRIPT_EXECUTION_TIMEOUT false|ReferenceError nope is not defined false|ERR_SCRIPT_EXECUTION_TIMEOUT Script execution timed out after 15ms|ERR_SCRIPT_EXECUTION_TIMEOUT undefined|ERR_SCRIPT_EXECUTION_TIMEOUT Script execution timed out after 30ms|499500 3"
    );
    assert!(t.elapsed() < slow_test_deadline(5), "{:?}", t.elapsed());
}

#[test]
fn vm_eval_syntax_errors_and_script_emulation() {
    let src = include_str!("../../thaw-registry/src/registry/builtins/system/vm_context.js").to_string() + "
      const t = (f) => { try { return f(); } catch (e) { return 'ERR:' + e.name; } };
      function Script(code) { const s = String(code); __thaw_vm_eval(s, 'f', true); this.s = s; }
      Script.prototype.runInContext = function (c) { return runInContext(this.s, c); };
      Script.prototype.runInThisContext = function () { return runInThisContext(this.s); };
      console.log(t(() => { new Script('return 1'); return 'compiled'; }), t(() => new Script('var = ;')));
      const c2 = createContext({}); const s = new Script('n = (typeof n === \"number\" ? n : 0) + 1'); s.runInContext(c2); s.runInContext(c2);
      console.log(c2.n, isContext(c2), isContext({}), new Script('1 + 1').runInThisContext());
      const ctx = createContext({ zz: 5 });
      console.log(runInContext('(function (a) {\\nreturn zz + a\\n})', ctx)(1), Function.apply(null, ['a', 'b'].concat('return a + b'))(2, 3), Function('__thaw_extensions', 'with (__thaw_extensions[0]) { return function () {\\nreturn q\\n}; }')([{ q: 7 }])());
      console.log(t(() => runInContext('let a = ;', createContext({}))), t(() => runInThisContext('let a = ;')), t(() => runInNewContext('return 1')), typeof __thaw_vm_eval('1', 'f', true), __thaw_vm_eval('1+1', 'f', false));";
    assert_eq!(
        one(&src),
        "ERR:SyntaxError ERR:SyntaxError|2 true false 2|6 5 7|ERR:SyntaxError ERR:SyntaxError ERR:SyntaxError undefined 2"
    );
}

/// A computed spec that names a bundled node builtin (absent from the factory's map) resolves like the
/// retired-engine lane's global `require(spec)` fallback; an unserved builtin still throws MODULE_NOT_FOUND.
#[test]
fn computed_builtin_require_falls_back_to_builtins() {
    use crate::host::{Native, Package};
    let bundle = r#"module.exports = (function(require) {
var __thaw_bundle_factories = {
"a/index.js": function(module, exports, require) {
  var n = ['f','s'].join('');
  exports.a = require(n) === require('node:fs');
  exports.b = typeof require('node:' + 'path').join;
  try { require('node:' + 'nonexistent'); } catch (e) { exports.d = e.code; }
  try { require('definitely-not-a-module-xyz'); } catch (e) { exports.c = e.code; }
  exports.probe = function () { return [exports.a, exports.b, exports.c, exports.d].join(); };
},
"node:fs": function(module, exports) { module.exports = { readFile: function () {} }; },
"node:path": function(module, exports) { module.exports = { join: function () {} }; },
};
var __thaw_bundle_require_maps = {
"a/index.js": { "node:fs": "node:fs", "node:path": "node:path" },
"node:fs": {}, "node:path": {},
};
var __thaw_bundle_entry_key = "a/index.js";
})(globalThis.require);"#;
    let mut p = Package::load(bundle).expect("loads");
    assert_eq!(
        p.call("probe", &[]).unwrap(),
        Native::Str("true,function,MODULE_NOT_FOUND,MODULE_NOT_FOUND".into())
    );
}

#[test]
fn node_module_bundle_gets_create_require_and_builtin_names() {
    use crate::host::{Native, Package};
    let bundle = r#"module.exports = (function(require) {
var __thaw_bundle_builtin_names = Object.freeze(["fs","module","path"]);
var __thaw_bundle_factories = {
"node:module": function(module, exports, require) {
  var set = new Set(__thaw_bundle_builtin_names.slice());
  function isBuiltin(n) { return set.has(String(n).replace(/^node:/, '')); }
  function apply1(fn, a) { return fn(a); }
  function base() { var r = __thaw_bundle_create_require('/tmp/example/main.js'); return apply1(r('node:path').basename, '/a/b.txt'); }
  function res() { var r = __thaw_bundle_create_require('/tmp/example/main.js'); return [r.resolve('node:path'), r.resolve('path'), r('path') === r('node:path')].join(); }
  function bad() { try { __thaw_bundle_create_require('/x')('nope-xyz'); } catch (e) { return e.code; } return 'none'; }
  module.exports = { isBuiltin: isBuiltin, base: base, res: res, bad: bad };
},
"node:path": function(module, exports) { function basename(p) { return p.split('/').pop(); } module.exports = { basename: basename }; },
"p/index.js": function(module, exports) { module.exports = { probe: function () { return typeof __thaw_bundle_create_require; } }; },
};
var __thaw_bundle_require_maps = { "node:module": {}, "node:path": {}, "p/index.js": {}, };
var __thaw_bundle_entry_key = "node:module";
})(globalThis.require);"#;
    assert!(crate::scan::scan_bundle(bundle).unwrap().is_clean());
    let mut p = Package::load(bundle).expect("loads");
    assert_eq!(p.call("base", &[]).unwrap(), Native::Str("b.txt".into()));
    assert_eq!(
        p.call("res", &[]).unwrap(),
        Native::Str("node:path,path,true".into())
    );
    assert_eq!(
        p.call("bad", &[]).unwrap(),
        Native::Str("MODULE_NOT_FOUND".into())
    );
    assert_eq!(
        p.call("isBuiltin", &[Native::Str("node:fs".into())])
            .unwrap(),
        Native::Bool(true)
    );
    assert_eq!(
        p.call("isBuiltin", &[Native::Str("fs".into())]).unwrap(),
        Native::Bool(true)
    );
    assert_eq!(
        p.call("isBuiltin", &[Native::Str("not-a-module".into())])
            .unwrap(),
        Native::Bool(false)
    );
    // a package that embeds the node:module factory gets the loader globals too (PR-2: not only the entry) ...
    let embedded = bundle.replace(
        r#"var __thaw_bundle_entry_key = "node:module";"#,
        r#"var __thaw_bundle_entry_key = "p/index.js";"#,
    );
    let mut q = Package::load(&embedded).expect("loads");
    assert_eq!(
        q.call("probe", &[]).unwrap(),
        Native::Str("function".into())
    );
    // ... and a package with no node:module factory gets none
    let none = embedded.replace(
        r#""node:module": function"#,
        r#""node:module-unused": function"#,
    );
    let mut r = Package::load(&none).expect("loads");
    assert_eq!(
        r.call("probe", &[]).unwrap(),
        Native::Str("undefined".into())
    );
}

/// A primitive rejection packet: only its value tag and payload words are set (no object, native or
/// aggregate identity). The owned result text is the `[native exception value]` placeholder.
fn primitive_exception_packet(
    tag: i64,
    number: f64,
    bigint: i64,
    boolean: bool,
    object: usize,
) -> thaw_arena::exception::ExceptionPacket {
    thaw_arena::exception::ExceptionPacket {
        id: 0,
        pending: 0,
        native_text: 0,
        native_error_identity: 0,
        object,
        native: 0,
        aggregate: 0,
        tag,
        number: number.to_bits(),
        bigint: bigint as u64,
        boolean: u64::from(boolean),
        _roots: Vec::new(),
        _owned_bytes: Vec::new(),
        _leases: Vec::new(),
    }
}

/// Runs a callback result that carries `packet` through the host's result unwrapping.
fn take_exception_packet(packet: thaw_arena::exception::ExceptionPacket) -> Ctl {
    let pointer = thaw_arena::owned_string(b"\x02[native exception value]");
    let (_, packet) = thaw_arena::exception::register_packet(packet).unwrap();
    assert!(thaw_arena::bind_owned_exception(pointer, packet));
    let mut it = Interp::new();
    match crate::host::take_callback_result(&mut it, pointer) {
        Err(ctl) => ctl,
        Ok(text) => panic!("expected a throw, got {text:?}"),
    }
}

#[test]
fn exception_packet_primitive_number_zero_survives() {
    // `throw 0`: the falsy reason must reach the JS side as the number 0, not an Error.
    let ctl = take_exception_packet(primitive_exception_packet(1, 0.0, 0, false, 0));
    assert!(matches!(ctl, Ctl::Throw(Value::Number(n)) if n == 0.0));
}

#[test]
fn exception_packet_primitive_tags_keep_their_values() {
    let bool_false = take_exception_packet(primitive_exception_packet(3, 0.0, 0, false, 0));
    assert!(matches!(bool_false, Ctl::Throw(Value::Bool(false))));
    let undef = take_exception_packet(primitive_exception_packet(5, 0.0, 0, false, 0));
    assert!(matches!(undef, Ctl::Throw(Value::Undefined)));
    let null = take_exception_packet(primitive_exception_packet(6, 0.0, 0, false, 0));
    assert!(matches!(null, Ctl::Throw(Value::Null)));
    let big = take_exception_packet(primitive_exception_packet(2, 0.0, -7, false, 0));
    assert!(matches!(
        big,
        Ctl::Throw(Value::BigInt(b)) if *b == num_bigint::BigInt::from(-7)
    ));
}

#[test]
fn exception_packet_with_object_identity_stays_an_error() {
    // An object-identity packet is not a primitive: it keeps the Error path (never the tag value).
    let ctl = take_exception_packet(primitive_exception_packet(1, 0.0, 0, false, 8));
    assert!(matches!(ctl, Ctl::Throw(Value::Object(_))));
}

#[test]
fn exception_packet_handle_value_returns_the_stored_object() {
    // A live handle id maps back to the very object it was stored for (same Rc, same properties).
    let mut it = Interp::new();
    let Ok(Value::Object(original)) =
        it.run("({ code: 'ERR_BAD_REQUEST', response: { status: 404 } })")
    else {
        panic!("object literal did not evaluate to an object");
    };
    let id = crate::host::store_handle(0, Value::Object(original.clone())) as u64;
    let Some(Value::Object(found)) = crate::host::handle_value(id) else {
        panic!("stored handle {id} did not resolve to an object");
    };
    assert!(Rc::ptr_eq(&original, &found));
    assert!(crate::host::handle_value(0).is_none());
    assert!(crate::host::handle_value(id + 1000).is_none());
}

#[test]
fn exception_packet_tag7_unknown_object_keeps_error_fallback() {
    // No tracked handle for the pointer (the lookup symbol is absent in unit tests): the old Error path.
    let mut packet = primitive_exception_packet(7, 0.0, 0, false, 0x1234);
    packet.pending = 0x1234;
    let ctl = take_exception_packet(packet);
    assert!(matches!(ctl, Ctl::Throw(Value::Object(_))));
}

#[test]
fn exception_packet_tag7_live_handle_rethrows_the_original_object() {
    // The guard plus lookup yields the stored object itself, not a fresh Error.
    let mut it = Interp::new();
    let Ok(Value::Object(original)) = it.run("({ code: 'ERR_BAD_REQUEST' })") else {
        panic!("object literal did not evaluate to an object");
    };
    let id = crate::host::store_handle(0, Value::Object(original.clone())) as u64;
    let mut packet = primitive_exception_packet(7, 0.0, 0, false, 0x1234);
    packet.pending = 0x1234;
    let Some(Value::Object(found)) = crate::host::original_js_exception_with(&packet, |_| id)
    else {
        panic!("tag-7 packet with a live handle did not yield the original object");
    };
    assert!(Rc::ptr_eq(&original, &found));
    // Non-zero pending/native_text (async-callback display text) still yields the same object.
    packet.pending = 0x9999;
    packet.native_text = 0x8888;
    let Some(Value::Object(found)) = crate::host::original_js_exception_with(&packet, |_| id)
    else {
        panic!("tag-7 packet with display text in pending/native_text did not yield the object");
    };
    assert!(Rc::ptr_eq(&original, &found));
    // The remaining identity fields still reject the packet.
    packet.native = 0x7777;
    assert!(crate::host::original_js_exception_with(&packet, |_| id).is_none());
    packet.native = 0;
    packet.aggregate = 0x6666;
    assert!(crate::host::original_js_exception_with(&packet, |_| id).is_none());
    packet.aggregate = 0;
    packet.tag = 6;
    assert!(crate::host::original_js_exception_with(&packet, |_| id).is_none());
    packet.tag = 7;
    packet.object = 0;
    assert!(crate::host::original_js_exception_with(&packet, |_| id).is_none());
}

#[test]
fn exception_packet_tag7_recorded_handle_id_resolves_when_lookup_misses() {
    // A throw on another thread: the tracked-root lookup misses (0), but the id recorded in the
    // packet's i64 slot still resolves to the original object.
    let mut it = Interp::new();
    let Ok(Value::Object(original)) = it.run("({ code: 'ERR_BAD_REQUEST' })") else {
        panic!("object literal did not evaluate to an object");
    };
    let id = crate::host::store_handle(0, Value::Object(original.clone())) as u64;
    let packet = primitive_exception_packet(7, 0.0, id as i64, false, 0x1234);
    let Some(Value::Object(found)) = crate::host::original_js_exception_with(&packet, |_| 0) else {
        panic!("tag-7 packet with a recorded handle id did not yield the original object");
    };
    assert!(Rc::ptr_eq(&original, &found));
    // No recorded id and no lookup hit stays on the framed-Error path.
    let packet = primitive_exception_packet(7, 0.0, 0, false, 0x1234);
    assert!(crate::host::original_js_exception_with(&packet, |_| 0).is_none());
}

/// A busy worker keeps the thaw-js loop alive; a native continuation that a timer made ready must still run inside
/// that loop (the compiled terminal loop's `turn_hook`), or the awaited `terminate()` never runs.
#[test]
fn busy_worker_does_not_starve_native_continuation() {
    use std::sync::atomic::{AtomicBool, Ordering};
    static RESUMED: AtomicBool = AtomicBool::new(false);
    // stands in for thaw_runtime_run_until_idle: the "native continuation" runs once the timer has fired
    fn hook(it: &mut Interp) -> bool {
        if RESUMED.load(Ordering::SeqCst) {
            return false;
        }
        let fired = it
            .run("globalThis.__fired === true")
            .map(|v| v.truthy())
            .unwrap_or(false);
        if fired {
            RESUMED.store(true, Ordering::SeqCst);
            let _ = it.run("globalThis.__w.terminate()");
            return true;
        }
        false
    }
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        // Interp is not Send: build it inside the thread
        let mut it = Interp::new();
        it.turn_hook = Some(hook);
        let _ = it.run_main(
            "const { Worker } = globalThis.__thaw_worker_threads_exports; \
             globalThis.__w = new Worker('while(true){}', { eval: true }); \
             setTimeout(() => { globalThis.__fired = true; }, 100);",
        );
        let _ = tx.send(RESUMED.load(Ordering::SeqCst));
    });
    assert_eq!(
        rx.recv_timeout(std::time::Duration::from_secs(10)),
        Ok(true)
    );
}

/// A pending 30 s timer must not hold back a worker's `message`: while the loop sleeps toward the timer it still polls the
/// worker every 2 ms (`platform_events_live`).
#[test]
fn pending_timer_does_not_delay_worker_message() {
    let mut it = Interp::new();
    let waiting = it
        .run(
            "globalThis.__t = setTimeout(() => {}, 30000); \
             globalThis.__w = new (globalThis.__thaw_worker_threads_exports.Worker)('require(\"node:worker_threads\").parentPort.postMessage(7)', { eval: true }); \
             new Promise((resolve) => globalThis.__w.on('message', resolve))",
        )
        .unwrap_or_else(|_| panic!("script must run"));
    let started = std::time::Instant::now();
    let settled = it
        .await_settled(&waiting)
        .unwrap_or_else(|_| panic!("loop runs"));
    let waited = started.elapsed();
    assert!(
        matches!(settled, Some(Ok(_))),
        "the worker's message arrives"
    );
    assert!(
        waited < std::time::Duration::from_secs(15),
        "message waited {waited:?} behind a 30 s timer"
    );
    it.run("clearTimeout(__t); __w.terminate()")
        .unwrap_or_else(|_| panic!("cleanup runs"));
    it.run_event_loop().unwrap_or_else(|_| panic!("loop ends"));
}

#[test]
fn terminate_after_exit_resolves_undefined_like_node() {
    // Node 22 (recorded with v22.23.1): the first terminate() resolves the exit code; once the worker
    // has exited, a repeated terminate() resolves undefined.
    let mut it = Interp::new();
    it.run_main("const Worker = globalThis.__thaw_worker_threads_exports.Worker; (async () => { const w = new Worker('void 0;', { eval: true }); const first = await w.terminate(); const again = await w.terminate(); console.log(typeof first, again === undefined); })();")
        .unwrap_or_else(|_| panic!("program runs"));
    assert_eq!(it.out.join("|"), "number true");
}

thread_local! {
    static FAKE_READY: RefCell<Vec<u32>> = const { RefCell::new(Vec::new()) };
}
static FAKE_PARKED: std::sync::Mutex<Vec<u32>> = std::sync::Mutex::new(Vec::new());

extern "C" fn fake_park_ready() {
    FAKE_READY.with(|ready| {
        FAKE_PARKED
            .lock()
            .unwrap()
            .extend(ready.borrow_mut().drain(..))
    });
}

extern "C" fn fake_adopt_ready() {
    let parked: Vec<u32> = FAKE_PARKED.lock().unwrap().drain(..).collect();
    FAKE_READY.with(|ready| ready.borrow_mut().extend(parked));
}

#[test]
fn ready_continuation_settled_on_a_coroutine_thread_reaches_the_host() {
    *crate::eventloop::TEST_READY_HOOKS.lock().unwrap() = Some((fake_park_ready, fake_adopt_ready));
    let mut it = crate::Interp::new();
    let emit = it.native(|_, _, _| {
        FAKE_READY.with(|ready| ready.borrow_mut().push(1));
        Ok(Value::Undefined)
    });
    // Shaped like the existing coroutine test: the callback is an argument, and the async body
    // (a coroutine thread) drives an async generator with for-await.
    let f = it
        .eval_function(
            "(async function (emit) { async function* gen() { yield 'done'; } \
             for await (const v of gen()) { emit(v); } })",
        )
        .expect("compiles");
    let started = it.call(&f, &Value::Undefined, &[emit]);
    if let Err(Ctl::Throw(v)) = &started {
        panic!("call threw: {}", it.to_str(v));
    }
    let looped = it.run_event_loop();
    if let Err(Ctl::Throw(v)) = &looped {
        panic!("loop threw: {}", it.to_str(v));
    }
    looped.expect("loop runs");
    // `emit` ran on the async body's coroutine thread; the hand-off must have carried its entry back here.
    assert_eq!(FAKE_READY.with(|ready| ready.borrow().clone()), vec![1]);
    *crate::eventloop::TEST_READY_HOOKS.lock().unwrap() = None;
}

const BYTES: &str = r#"module.exports = (function(require){
var __thaw_bundle_factories = {
"b/index.js": function(module, exports, require) {
  exports.make = function () { return Buffer.from([1, 2, 3]); };
  exports.make8 = function () { return new Uint8Array([9]); };
  exports.echo = function (b) { return b; };
  exports.shape = function (b) { return [b.length, Buffer.isBuffer(b), b[2]].join(','); };
  exports.fill = function (b) { for (var i = 0; i < b.length; i++) b[i] = 7; return b; };
},
};
var __thaw_bundle_require_maps = { "b/index.js": {}, };
var __thaw_bundle_entry_key = "b/index.js";
})(globalThis.require);"#;

/// `{"__thaw_tjs_bytes__": ...}` argument node for `data`, as the compiled side sends it.
fn tj35_bytes_arg(data: &[u8]) -> String {
    use base64::Engine as _;
    let b64 = base64::engine::general_purpose::STANDARD.encode(data);
    format!(r#"{{"__thaw_tjs_bytes__":{{"k":"Buffer","b64":"{b64}"}}}}"#)
}

#[test]
fn tj35_bytes_cross_the_typed_abi_as_tagged_buffers_both_ways() {
    use std::ffi::CString;
    let bundle = CString::new(BYTES).unwrap();
    assert_eq!(
        crate::host::thaw_tjs_register(c"bt".as_ptr(), bundle.as_ptr()),
        1
    );
    // a Buffer and a Uint8Array both leave as the Buffer shape the compiled side decodes as Bytes
    assert_eq!(
        typed_call("bt::make", "[]").unwrap(),
        r#"{"type":"Buffer","data":[1,2,3]}"#
    );
    assert_eq!(
        typed_call("bt::make8", "[]").unwrap(),
        r#"{"type":"Buffer","data":[9]}"#
    );
    // the tagged node is rebuilt as a real Buffer
    // (a string result is JSON text, so it is quoted)
    assert_eq!(
        typed_call("bt::shape", &format!("[{}]", tj35_bytes_arg(&[1, 2, 3]))).unwrap(),
        "\"3,true,3\""
    );
    assert_eq!(
        typed_call("bt::shape", &format!("[{}]", tj35_bytes_arg(&[]))).unwrap(),
        "\"0,true,\""
    );
    // every byte value survives both directions
    let all: Vec<u8> = (0..=255).collect();
    let echoed = format!(
        r#"{{"type":"Buffer","data":[{}]}}"#,
        all.iter().map(u8::to_string).collect::<Vec<_>>().join(",")
    );
    assert_eq!(
        typed_call("bt::echo", &format!("[{}]", tj35_bytes_arg(&all))).unwrap(),
        echoed
    );
    // a mutated argument comes back with the new bytes (the compiled side copies them back)
    assert_eq!(
        typed_call("bt::fill", &format!("[{}]", tj35_bytes_arg(&[1, 2, 3]))).unwrap(),
        r#"{"type":"Buffer","data":[7,7,7]}"#
    );
    // a user object with the Buffer shape is not revived: only the tagged node is
    assert_eq!(
        typed_call("bt::shape", r#"[{"type":"Buffer","data":[1]}]"#).unwrap(),
        "\",false,\""
    );
}

const UNDEF: &str = r#"module.exports = (function(require){
var __thaw_bundle_factories = {
"ud/index.js": function(module, exports, require) {
  exports.nothing = function () {};
  exports.nul = function () { return null; };
},
};
var __thaw_bundle_require_maps = { "ud/index.js": {}, };
var __thaw_bundle_entry_key = "ud/index.js";
})(globalThis.require);"#;

#[test]
fn tj46_undefined_result_keeps_the_marker() {
    use std::ffi::CString;
    let bundle = CString::new(UNDEF).unwrap();
    assert_eq!(
        crate::host::thaw_tjs_register(c"ud".as_ptr(), bundle.as_ptr()),
        1
    );
    // a top-level undefined keeps the marker so the compiled side can tell it from null
    assert_eq!(
        typed_call("ud::nothing", "[]").unwrap(),
        r#"{"$__thaw_napi_undefined$":true}"#
    );
    assert_eq!(typed_call("ud::nul", "[]").unwrap(), "null");
}

const BYTES_KIND: &str = r#"module.exports = (function(require){
var __thaw_bundle_factories = {
"k/index.js": function(module, exports, require) {
  exports.proto = function (b) { return [b.length, Buffer.isBuffer(b), b instanceof Uint8Array].join(','); };
},
};
var __thaw_bundle_require_maps = { "k/index.js": {}, };
var __thaw_bundle_entry_key = "k/index.js";
})(globalThis.require);"#;

#[test]
fn tj35_bytes_kind_selects_buffer_or_plain_uint8array_on_the_tagged_node() {
    use base64::Engine as _;
    use std::ffi::CString;
    let bundle = CString::new(BYTES_KIND).unwrap();
    assert_eq!(
        crate::host::thaw_tjs_register(c"bk".as_ptr(), bundle.as_ptr()),
        1
    );
    let b64 = base64::engine::general_purpose::STANDARD.encode([1u8, 2, 3]);
    // `k: "Uint8Array"` revives a plain Uint8Array: not a Buffer, no Buffer prototype
    assert_eq!(
        typed_call(
            "bk::proto",
            &format!(r#"[{{"__thaw_tjs_bytes__":{{"k":"Uint8Array","b64":"{b64}"}}}}]"#)
        )
        .unwrap(),
        "\"3,false,true\""
    );
    // `k: "Buffer"` keeps the Buffer prototype
    assert_eq!(
        typed_call(
            "bk::proto",
            &format!(r#"[{{"__thaw_tjs_bytes__":{{"k":"Buffer","b64":"{b64}"}}}}]"#)
        )
        .unwrap(),
        "\"3,true,true\""
    );
}

#[test]
fn tj35_branded_buffer_wrapper_node_revives_from_its_data_array() {
    use std::ffi::CString;
    let bundle = CString::new(BYTES_KIND).unwrap();
    assert_eq!(
        crate::host::thaw_tjs_register(c"bkd".as_ptr(), bundle.as_ptr()),
        1
    );
    // the Json-routed form carries `data` (a number array) instead of `b64`
    assert_eq!(
        typed_call(
            "bkd::proto",
            r#"[{"__thaw_tjs_bytes__":{"k":"Buffer","data":[1,2]}}]"#
        )
        .unwrap(),
        "\"2,true,true\""
    );
}

#[test]
fn defer_thenable_passes_non_thenables_through() {
    assert_eq!(
        one("var o = {}; console.log(__thaw_defer_thenable(5), __thaw_defer_thenable(null) === null, __thaw_defer_thenable(o) === o, typeof globalThis.__thaw_defer_thenable)"),
        "5 true true function"
    );
}

#[test]
fn defer_thenable_adopts_a_thenable_and_reads_then_once() {
    let (out, _) = main_run(
        "var reads = 0; var t = { get then() { reads++; return function (r) { r(7); }; } };
         (async () => { console.log(await __thaw_defer_thenable(t), reads); })();",
    );
    assert_eq!(out.join("|"), "7 1");
}

#[test]
fn defer_thenable_turns_a_throwing_then_getter_into_a_rejection() {
    let (out, _) = main_run(
        "var bad = { get then() { throw new Error('boom'); } };
         var p = __thaw_defer_thenable(bad);
         console.log(p instanceof Promise);
         (async () => { try { await p; console.log('no'); } catch (e) { console.log('caught', e.message); } })();",
    );
    assert_eq!(out.join("|"), "true|caught boom");
}

#[test]
fn array_values_iterates_a_proxy_through_its_traps() {
    assert_eq!(
        one("var t = []; var p = new Proxy(t, { get(_, k, r) { if (k === 'length') return 2; if (k === '0') return 'a'; if (k === '1') return 'b'; return Reflect.get(t, k, r); } }); console.log([...p].join())"),
        "a,b"
    );
    assert_eq!(
        one("var h = new Proxy([], { get(_, k) { if (k === 'length') return 2; if (k === '1') return 'x'; return Reflect.get(Array.prototype, k); } }); var s = [...h]; console.log(s.length, 0 in s, s[1])"),
        "2 true x"
    );
}

#[test]
fn reflect_get_runs_an_accessor_with_the_receiver() {
    assert_eq!(
        one("var t = { get x() { return this.v; } }; var r = { v: 7 }; console.log(Reflect.get(t, 'x', r), Reflect.get(t, 'x'), Reflect.get(Object.create(t), 'x', r));"),
        "7 undefined 7"
    );
}

#[test]
fn reflect_get_without_receiver_and_data_props_unchanged() {
    assert_eq!(
        one("var a = [1, 2]; console.log(Reflect.get(a, 'length', {}), Reflect.get({ y: 3 }, 'y', {}), Reflect.get(a, 0));"),
        "2 3 1"
    );
}

#[test]
fn reflect_get_inherited_getter_sees_proxy_receiver() {
    assert_eq!(
        one("var seen; var t = Object.create({ get g() { seen = this; return 1; } }); var p = new Proxy(t, { get(tg, k, r) { return Reflect.get(tg, k, r); } }); p.g; console.log(seen === p);"),
        "true"
    );
}

#[test]
fn reflect_set_writes_through_the_receiver() {
    assert_eq!(
        one("var t = { set x(v) { this.y = v; } }; var r = {}; console.log(Reflect.set(t, 'x', 1, r), r.y, t.y);"),
        "true 1 undefined"
    );
}

#[test]
fn reflect_set_returns_false_instead_of_writing_when_refused() {
    assert_eq!(
        one("console.log(Reflect.set(Object.freeze({ a: 1 }), 'a', 2), Reflect.set({ get g() { return 1; } }, 'g', 2), Reflect.set({}, 'x', 1));"),
        "false false true"
    );
    assert_eq!(
        one("var r = Object.preventExtensions({}); console.log(Reflect.set({}, 'z', 1, r), r.z);"),
        "false undefined"
    );
    assert_eq!(
        one("try { Reflect.set(1, 'a', 2); console.log('no'); } catch (e) { console.log(e.constructor.name); }"),
        "TypeError"
    );
}

#[test]
fn reflect_define_property_returns_the_trap_boolean() {
    assert_eq!(
        one("console.log(Reflect.defineProperty(Object.freeze({}), 'a', { value: 1 }), Reflect.defineProperty({}, 'a', { value: 1 }), Reflect.defineProperty(new Proxy({}, { defineProperty() { return false; } }), 'a', { value: 1 }));"),
        "false true false"
    );
}

#[test]
fn reflect_delete_property_reports_the_result() {
    assert_eq!(
        one("console.log(Reflect.deleteProperty(Object.seal({ s: 1 }), 's'), Reflect.deleteProperty({ a: 1 }, 'a'), Reflect.deleteProperty({}, 'missing'));"),
        "false true true"
    );
}

#[test]
fn reflect_set_prototype_of_returns_false_instead_of_throwing() {
    assert_eq!(
        one("console.log(Reflect.setPrototypeOf(Object.preventExtensions({}), {}), Reflect.setPrototypeOf({}, null));"),
        "false true"
    );
    assert_eq!(
        one("var a = {}; var b = Object.create(a); console.log(Reflect.setPrototypeOf(a, b));"),
        "false"
    );
}

#[test]
fn reflect_is_extensible_and_prevent_extensions_exist() {
    assert_eq!(
        one("var q = {}; console.log(Reflect.isExtensible(q), Reflect.preventExtensions(q), Reflect.isExtensible(q));"),
        "true true false"
    );
}

#[test]
fn nonextensible_closure_redefines_its_synthesized_name_and_length() {
    assert_eq!(
        one("var f = () => {}; Object.preventExtensions(f); console.log(Reflect.defineProperty(f, 'length', { value: 0, writable: false, enumerable: false, configurable: true }), Reflect.defineProperty(f, 'name', { value: 'q', configurable: true }), f.name, Reflect.defineProperty(f, 'name', { value: 'r', configurable: true }), Reflect.defineProperty(f, 'extra', { value: 1 }));"),
        "true true q true false"
    );
}

#[test]
fn reflect_construct_takes_the_prototype_from_new_target() {
    assert_eq!(
        one("function F() { this.x = 1; } function A() {} A.prototype.hi = 1; var inst = Reflect.construct(F, [], A); console.log(Object.getPrototypeOf(inst) === A.prototype, inst.x, inst instanceof A);"),
        "true 1 true"
    );
}

#[test]
fn reflect_non_object_arguments_throw_type_error() {
    assert_eq!(
        one("function F() {} try { Reflect.construct(F, 1); console.log('no'); } catch (e) { console.log(e.constructor.name); } try { Reflect.getPrototypeOf(1); console.log('no'); } catch (e) { console.log(e.constructor.name); } try { Reflect.apply(Math.max, null, 1); console.log('no'); } catch (e) { console.log(e.constructor.name); }"),
        "TypeError|TypeError|TypeError"
    );
}

#[test]
fn reflect_set_through_a_proxy_receiver_reaches_the_target() {
    assert_eq!(
        one("var log = []; var p = new Proxy({}, { set(t, k, v, r) { log.push(k); return Reflect.set(t, k, v, r); } }); p.a = 5; console.log(log.join(), p.a);"),
        "a 5"
    );
}

#[test]
fn reflect_set_array_index_and_length() {
    assert_eq!(
        one("var arr = [1, 2]; console.log(Reflect.set(arr, 1, 9), arr[1], Reflect.set(arr, 'length', 1), arr.length);"),
        "true 9 true 1"
    );
}

#[test]
fn process_emit_warning_emits_warning_event_on_next_tick() {
    let out = run_loop(
        "process.on('warning', function (w) { console.log(w.name, w.code, w.count, w.type); });
process.emitWarning('dep', 'DeprecationWarning', 'DEP0XXX');
process.emitWarning('plain');
var e = new Error('m'); e.name = 'MaxListenersExceededWarning'; e.count = 2; e.type = 'x'; process.emitWarning(e);
process.emitWarning('o', { type: 'T', code: 'C' });
console.log('sync');",
    );
    assert_eq!(
        out,
        "sync|DeprecationWarning DEP0XXX undefined undefined|Warning undefined undefined undefined|MaxListenersExceededWarning undefined 2 x|T C undefined undefined"
    );
}

#[test]
fn process_emit_warning_without_listener_writes_stderr_line() {
    let mut it = Interp::new();
    it.run("process.emitWarning('plain');")
        .expect("script runs");
    it.run_event_loop().expect("loop runs");
    let lines: Vec<&String> = it
        .err
        .iter()
        .filter(|l| l.contains("Warning: plain"))
        .collect();
    assert_eq!(lines.len(), 1, "{:?}", it.err);
}

#[test]
fn process_chdir_changes_cwd_and_throws_enoent_on_missing_dir() {
    let original = std::env::current_dir().unwrap();
    let dir = std::env::temp_dir().join(format!("thaw-chdir-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let dir = dir.canonicalize().unwrap().display().to_string();
    let src = format!(
        "process.chdir({dir:?}); console.log(process.cwd());
         try {{ process.chdir('/nope/thaw-missing'); }} catch (e) {{ console.log(e.code, e.message); }}"
    );
    let out = run(&src);
    std::env::set_current_dir(&original).unwrap();
    assert_eq!(
        out,
        [
            dir.clone(),
            format!(
                "ENOENT ENOENT: no such file or directory, chdir '{dir}' -> '/nope/thaw-missing'"
            ),
        ]
    );
}

#[test]
fn property_is_enumerable_forwards_to_proxy_descriptor() {
    assert_eq!(
        one("var p = new Proxy({a:1}, {}); console.log(p.propertyIsEnumerable('a'), Object.prototype.propertyIsEnumerable.call(p,'b'))"),
        "true false"
    );
}

#[test]
fn property_is_enumerable_uses_proxy_trap_enumerable_flag() {
    assert_eq!(
        one("var p = new Proxy({a:1}, { getOwnPropertyDescriptor(t,k){ return { value: 1, enumerable: false, configurable: true }; } }); console.log(p.propertyIsEnumerable('a'))"),
        "false"
    );
}

#[test]
fn property_is_enumerable_sees_accessor_on_proxy_target() {
    assert_eq!(
        one("var t = {}; Object.defineProperty(t,'a',{get(){return 1},enumerable:true,configurable:true}); var p = new Proxy(t,{}); console.log(Object.keys(p).join(), p.propertyIsEnumerable('a'))"),
        "a true"
    );
}

#[test]
fn performance_now_is_sub_millisecond_and_monotonic() {
    assert_eq!(
        one("let p = performance.now(), mono = true, frac = false;
             for (let i = 0; i < 100000 && !frac; i++) { const n = performance.now(); if (n < p) mono = false; if (n % 1 !== 0) frac = true; p = n; }
             console.log(typeof p, mono, frac);"),
        "number true true"
    );
}

#[test]
fn loop_stats_are_zero_before_the_loop_and_split_idle_after() {
    let (out, _) = main_run(
        "const a = __thaw_loop_stats(); console.log(a[0] === 0 && a[1] === 0);
         // armed from a loop callback
         setTimeout(() => setTimeout(() => { const s = __thaw_loop_stats(); console.log(s[1] > 0, s[0] >= 0); }, 15), 0);",
    );
    assert_eq!(out.join("|"), "true|true true");
}

#[test]
fn push_on_proxy_forwards_to_target_array() {
    assert_eq!(
        one("var t = [1]; var p = new Proxy(t, { get(tg, k) { return tg[k]; }, set(tg, k, v) { tg[k] = v; return true; } }); var n = p.push(2, 3); console.log(n, t.length, t.join())"),
        "3 3 1,2,3"
    );
}

#[test]
fn array_slice_call_on_typed_array_copies_elements() {
    assert_eq!(
        one("const u = new Uint8Array([1, 2, 3]); console.log(JSON.stringify(Array.prototype.slice.call(u)))"),
        "[1,2,3]"
    );
    assert_eq!(
        one("const u = new Uint8Array([1, 2, 3]); console.log(JSON.stringify([Array.prototype.slice.call(u, -2), Array.prototype.slice.call(u, 1, 2), Array.prototype.slice.call(u, 1, -1)]))"),
        "[[2,3],[2],[2]]"
    );
}

#[test]
fn array_slice_call_on_array_like_objects_and_arguments() {
    assert_eq!(
        one("console.log(JSON.stringify(Array.prototype.slice.call({ 0: 'a', 1: 'b', length: 2 })))"),
        r#"["a","b"]"#
    );
    assert_eq!(
        one("function f() { return Array.prototype.slice.call(arguments, 1); } console.log(JSON.stringify(f(1, 2, 3)))"),
        "[2,3]"
    );
}

#[test]
fn array_slice_call_on_buffer_and_string() {
    assert_eq!(
        one("console.log(JSON.stringify(Array.prototype.slice.call(Buffer.from([5, 6, 7]), 1)))"),
        "[6,7]"
    );
    assert_eq!(
        one("console.log(JSON.stringify(Array.prototype.slice.call('abc', 1)))"),
        r#"["b","c"]"#
    );
}

#[test]
fn array_slice_call_result_is_a_fresh_array_not_a_view() {
    assert_eq!(
        one("const u = new Uint8Array([1, 2]); const r = Array.prototype.slice.call(u); r[0] = 9; console.log(u[0], Array.isArray(r), r.length)"),
        "1 true 2"
    );
}

#[test]
fn push_on_plain_array_is_unchanged() {
    assert_eq!(
        one("var a = [1]; var n = a.push(2, 3); console.log(n, a.join())"),
        "3 1,2,3"
    );
}

#[test]
fn push_on_a_plain_object_is_generic() {
    assert_eq!(
        one("var o = {}; try { console.log(Array.prototype.push.call(o, 1), o.length, o[0]); } catch (e) { console.log(e.name, e.message); }"),
        "1 1 1"
    );
}

#[test]
fn pop_on_proxy_forwards_to_target_array() {
    assert_eq!(
        one("var t = [1, 2]; var p = new Proxy(t, { get(tg, k) { return tg[k]; }, set(tg, k, v) { tg[k] = v; return true; }, deleteProperty(tg, k) { delete tg[k]; return true; } }); var v = p.pop(); console.log(v, t.length, t.join())"),
        "2 1 1"
    );
}

#[test]
fn process_argv_starts_with_the_host_binary() {
    let host = std::env::args().next().expect("test binary has argv[0]");
    assert_eq!(
        one(&format!(
            "console.log(process.argv.length >= 1, process.argv[0] === {host:?}, typeof process.argv[0])"
        )),
        "true true string"
    );
}

/// A fresh fixture directory for the disk CommonJS loader tests (removed and recreated per run).
fn main_file_fixture(name: &str) -> std::path::PathBuf {
    let dir = std::env::temp_dir().join(format!("thaw-main-file-{}-{name}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

#[test]
fn main_file_loader_resolves_relative_json_and_index() {
    let dir = main_file_fixture("resolve");
    std::fs::create_dir_all(dir.join("sub")).unwrap();
    std::fs::write(
        dir.join("main.js"),
        "const h = require('./h');\nconst d = require('./d.json');\nconst i = require('./sub');\n\
         console.log([h, d.k, i.name, __filename, __dirname, require.main === module, this === module.exports].join('|'));\n",
    )
    .unwrap();
    std::fs::write(dir.join("h.js"), "module.exports = 'helper';\n").unwrap();
    std::fs::write(dir.join("d.json"), "{\"k\": 1}").unwrap();
    std::fs::write(dir.join("sub").join("index.js"), "exports.name = 'sub';\n").unwrap();
    let main = dir.join("main.js").display().to_string();
    let mut it = Interp::new();
    assert_eq!(it.run_main_file(&main).ok(), Some(0));
    let d = dir.display();
    assert_eq!(
        it.out.join("\n"),
        format!("helper|1|sub|{d}/main.js|{d}|true|true")
    );
}

#[test]
fn main_file_loader_caches_cycles_and_reports_missing() {
    let dir = main_file_fixture("cycle");
    std::fs::write(
        dir.join("main.js"),
        "const a = require('./a');\n\
         try { require('./nope'); } catch (e) { console.log(e.code, e.message); }\n\
         console.log([a.before, a.fromB, a.done, require('./a') === a].join(','));\n",
    )
    .unwrap();
    std::fs::write(
        dir.join("a.js"),
        "exports.before = true;\nconst b = require('./b');\nexports.fromB = b.sawA;\nexports.done = true;\n",
    )
    .unwrap();
    std::fs::write(
        dir.join("b.js"),
        "const a = require('./a');\nexports.sawA = a.before;\n",
    )
    .unwrap();
    let mut it = Interp::new();
    assert_eq!(
        it.run_main_file(&dir.join("main.js").display().to_string())
            .ok(),
        Some(0)
    );
    assert_eq!(
        it.out,
        vec![
            "MODULE_NOT_FOUND Cannot find module './nope'".to_string(),
            "true,true,true,true".to_string(),
        ]
    );
}

#[test]
fn main_file_loader_strips_shebang_and_binds_this_to_exports() {
    let dir = main_file_fixture("shebang");
    std::fs::write(
        dir.join("main.js"),
        "console.log(require('./s').kind, require('./s').self);\n",
    )
    .unwrap();
    std::fs::write(
        dir.join("s.js"),
        "#!/usr/bin/env node\nexports.kind = typeof module.exports;\nexports.self = this === module.exports;\n",
    )
    .unwrap();
    let mut it = Interp::new();
    assert_eq!(
        it.run_main_file(&dir.join("main.js").display().to_string())
            .ok(),
        Some(0)
    );
    assert_eq!(it.out, vec!["object true".to_string()]);
}

#[test]
fn main_file_loader_resolves_package_main_for_directories() {
    let dir = main_file_fixture("package-main");
    std::fs::create_dir_all(dir.join("a/lib")).unwrap();
    std::fs::create_dir_all(dir.join("b/dist")).unwrap();
    std::fs::create_dir_all(dir.join("c")).unwrap();
    std::fs::write(
        dir.join("main.js"),
        "console.log([require('./a'), require('./b'), require('./c')].join(','));\n",
    )
    .unwrap();
    std::fs::write(dir.join("a/package.json"), r#"{"main":"lib/value"}"#).unwrap();
    std::fs::write(
        dir.join("a/lib/value.js"),
        "module.exports = 'extensionless';\n",
    )
    .unwrap();
    std::fs::write(dir.join("b/package.json"), r#"{"main":"dist"}"#).unwrap();
    std::fs::write(
        dir.join("b/dist/index.js"),
        "module.exports = 'dir-main';\n",
    )
    .unwrap();
    std::fs::write(dir.join("c/package.json"), r#"{"main":"missing.js"}"#).unwrap();
    std::fs::write(
        dir.join("c/index.js"),
        "module.exports = 'index-fallback';\n",
    )
    .unwrap();
    let mut it = Interp::new();
    assert_eq!(
        it.run_main_file(&dir.join("main.js").display().to_string())
            .ok(),
        Some(0)
    );
    assert_eq!(
        it.out,
        vec!["extensionless,dir-main,index-fallback".to_string()]
    );
}

#[test]
fn main_file_loader_does_not_resolve_cjs_candidates() {
    let dir = main_file_fixture("no-cjs");
    std::fs::create_dir_all(dir.join("d")).unwrap();
    std::fs::write(
        dir.join("main.js"),
        "for (const r of ['./c', './d']) { try { console.log(require(r)); } catch (e) { console.log(e.code); } }\n",
    )
    .unwrap();
    std::fs::write(dir.join("c.cjs"), "module.exports = 'cjs';\n").unwrap();
    std::fs::write(dir.join("d/index.cjs"), "module.exports = 'index-cjs';\n").unwrap();
    let mut it = Interp::new();
    assert_eq!(
        it.run_main_file(&dir.join("main.js").display().to_string())
            .ok(),
        Some(0)
    );
    assert_eq!(
        it.out,
        vec![
            "MODULE_NOT_FOUND".to_string(),
            "MODULE_NOT_FOUND".to_string()
        ]
    );
}

#[test]
fn main_file_loader_walks_node_modules_up_the_tree() {
    let dir = main_file_fixture("node-modules");
    std::fs::create_dir_all(dir.join("node_modules/pkg")).unwrap();
    std::fs::create_dir_all(dir.join("x/y")).unwrap();
    std::fs::write(
        dir.join("x/y/main.js"),
        "console.log(require('pkg') + ':' + require('pkg/sub'));\n",
    )
    .unwrap();
    std::fs::write(
        dir.join("node_modules/pkg/index.js"),
        "module.exports = 'pkg';\n",
    )
    .unwrap();
    std::fs::write(
        dir.join("node_modules/pkg/sub.js"),
        "module.exports = 'sub';\n",
    )
    .unwrap();
    let mut it = Interp::new();
    assert_eq!(
        it.run_main_file(&dir.join("x/y/main.js").display().to_string())
            .ok(),
        Some(0)
    );
    assert_eq!(it.out, vec!["pkg:sub".to_string()]);
}

#[test]
fn main_file_loader_resolves_package_exports_with_conditions_and_patterns() {
    let dir = main_file_fixture("exports");
    std::fs::create_dir_all(dir.join("node_modules/ex/dist")).unwrap();
    std::fs::write(
        dir.join("node_modules/ex/package.json"),
        r#"{"main":"wrong.js","exports":{".":{"import":"./esm.js","node":"./entry.js","default":"./wrong.js"},"./feature":{"require":"./feature.js"},"./features/*":{"require":"./dist/*.js"},"./escape":"../outside.js","./sync":{"module-sync":"./feature.js","default":"./wrong.js"},"./hidden-null":null}}"#,
    )
    .unwrap();
    std::fs::write(
        dir.join("node_modules/ex/entry.js"),
        "module.exports = 'entry';\n",
    )
    .unwrap();
    std::fs::write(
        dir.join("node_modules/ex/feature.js"),
        "module.exports = 'feature';\n",
    )
    .unwrap();
    std::fs::write(
        dir.join("node_modules/ex/dist/math.js"),
        "module.exports = 'math';\n",
    )
    .unwrap();
    std::fs::write(
        dir.join("main.js"),
        "for (const r of ['ex', 'ex/feature', 'ex/features/math', 'ex/hidden', 'ex/escape', 'ex/hidden-null', 'ex/sync']) { try { console.log(require(r)); } catch (e) { console.log(e.code); } }\n",
    )
    .unwrap();
    let mut it = Interp::new();
    assert_eq!(
        it.run_main_file(&dir.join("main.js").display().to_string())
            .ok(),
        Some(0)
    );
    assert_eq!(
        it.out,
        vec![
            "entry".to_string(),
            "feature".to_string(),
            "math".to_string(),
            "ERR_PACKAGE_PATH_NOT_EXPORTED".to_string(),
            "ERR_INVALID_PACKAGE_TARGET".to_string(),
            "ERR_PACKAGE_PATH_NOT_EXPORTED".to_string(),
            "feature".to_string(),
        ]
    );
}

#[test]
fn main_file_loader_resolves_package_imports_for_the_nearest_scope() {
    let dir = main_file_fixture("imports");
    std::fs::create_dir_all(dir.join("internal/features")).unwrap();
    std::fs::create_dir_all(dir.join("workers")).unwrap();
    std::fs::write(
        dir.join("package.json"),
        r##"{"imports":{"#tool":{"node":"./internal/tool.js","default":"./wrong.js"},"#features/*":"./internal/features/*.js","#escape":"../outside.js"}}"##,
    )
    .unwrap();
    std::fs::write(dir.join("internal/tool.js"), "module.exports = 11;\n").unwrap();
    std::fs::write(
        dir.join("internal/features/math.js"),
        "module.exports = 12;\n",
    )
    .unwrap();
    std::fs::write(
        dir.join("workers/main.js"),
        "for (const r of ['#tool', '#features/math', '#missing', '#escape']) { try { console.log(require(r)); } catch (e) { console.log(e.code); } }\n",
    )
    .unwrap();
    let mut it = Interp::new();
    assert_eq!(
        it.run_main_file(&dir.join("workers/main.js").display().to_string())
            .ok(),
        Some(0)
    );
    assert_eq!(
        it.out,
        vec![
            "11".to_string(),
            "12".to_string(),
            "ERR_PACKAGE_IMPORT_NOT_DEFINED".to_string(),
            "ERR_INVALID_PACKAGE_TARGET".to_string(),
        ]
    );
}

const PROBE_BUNDLE: &str = r#"module.exports = (function(require){
var __thaw_bundle_factories = {
"tpa/index.js": function(module, exports, require) {
  exports.u8 = new Uint8Array([1, 2]);
  exports.u8x = Object.assign(new Uint8Array([1, 2]), { x: 3 });
  exports.buf = Buffer.from([1]);
  exports.obj = { a: 1 };
},
};
var __thaw_bundle_require_maps = { "tpa/index.js": {}, };
var __thaw_bundle_entry_key = "tpa/index.js";
})(globalThis.require);"#;

#[test]
fn typed_array_handle_probe_reports_name_and_values() {
    use crate::host::{thaw_tjs_get_global, thaw_tjs_handle_typed_array_probe, thaw_tjs_register};
    use std::ffi::{CStr, CString};
    let source = CString::new(PROBE_BUNDLE).unwrap();
    assert_eq!(thaw_tjs_register(c"tpa".as_ptr(), source.as_ptr()), 1);
    let probe_of = |export: &str| {
        let handle = thaw_tjs_get_global(CString::new(format!("tpa::{export}")).unwrap().as_ptr());
        assert!(handle > 0, "{export}");
        let text = thaw_tjs_handle_typed_array_probe(handle as u64);
        if text.is_null() {
            return None;
        }
        let owned = unsafe { CStr::from_ptr(text) }
            .to_str()
            .unwrap()
            .to_string();
        unsafe { thaw_arena::destroy_string(text) };
        Some(owned)
    };
    assert_eq!(
        probe_of("u8").as_deref(),
        Some(r#"{"n":"Uint8Array","v":["1","2"]}"#)
    );
    // non-index own properties ride along as `e` (console.log prints `x: 3` after the items)
    assert_eq!(
        probe_of("u8x").as_deref(),
        Some(r#"{"n":"Uint8Array","v":["1","2"],"e":[["x","n","3"]]}"#)
    );
    // a Buffer answers its own name (the console prints `<Buffer ..>`), and a plain object is not a typed array
    assert_eq!(
        probe_of("buf").as_deref(),
        Some(r#"{"n":"Buffer","v":["1"]}"#)
    );
    assert_eq!(probe_of("obj"), None);
}

const LENGTH_BUNDLE: &str = r#"module.exports = (function(require){
var __thaw_bundle_factories = {
"lenb/index.js": function(module, exports, require) {
  exports.len = function (f) { return f.length; };
},
};
var __thaw_bundle_require_maps = { "lenb/index.js": {}, };
var __thaw_bundle_entry_key = "lenb/index.js";
})(globalThis.require);"#;

#[test]
fn compiled_callback_function_length_is_its_declared_arity() {
    use crate::host::{thaw_tjs_register_callback, Native, Package};
    let four = thaw_tjs_register_callback(sum_adapter as *const _, std::ptr::null(), 4);
    let mut p = Package::load(LENGTH_BUNDLE).expect("loads");
    assert_eq!(
        p.call("len", &[callback_marker(four)]).ok(),
        Some(Native::Number(4.0))
    );
}

#[test]
fn compiled_rest_callback_length_leaves_out_the_rest_parameter() {
    use crate::host::*;
    let source = std::ffi::CString::new(LENGTH_BUNDLE).unwrap();
    assert_eq!(thaw_tjs_register(c"lenb".as_ptr(), source.as_ptr()), 1);
    // three declared parameters, the last one a rest parameter: `length` is 2
    let made = thaw_tjs_register_native_callback_graph(
        graph_adapter as *const _,
        std::ptr::null(),
        0,
        3,
        0,
        std::ptr::null(),
        1,
    );
    assert!(made.error.is_null() && made.value > 0);
    let callback = made.value;
    let function = thaw_tjs_get_global(c"lenb::len".as_ptr());
    assert!(function > 0);
    let wire = std::ffi::CString::new(format!(
        "{{\"root\":{{\"r\":0}},\"nodes\":[{{\"a\":[{{\"r\":1}}]}},{{\"hdl\":{callback}}}]}}"
    ))
    .unwrap();
    thaw_tjs_retain_handle(callback as i64);
    let result =
        thaw_tjs_call_handle_handle_graph_args_result(function as u64, wire.as_ptr(), false);
    assert!(result.error.is_null());
    assert_eq!(
        unsafe { std::ffi::CStr::from_ptr(thaw_tjs_handle_to_string(result.value)) }
            .to_str()
            .unwrap(),
        "2"
    );
}

const NUMBER_BUNDLE: &str = r#"module.exports = (function(require){
var __thaw_bundle_factories = {
"nfn/index.js": function(module, exports, require) {
  exports.num = function (x) { return x; };
},
};
var __thaw_bundle_require_maps = { "nfn/index.js": {}, };
var __thaw_bundle_entry_key = "nfn/index.js";
})(globalThis.require);"#;

#[test]
fn typed_call_result_marks_non_finite_numbers() {
    use std::ffi::CString;
    let bundle = CString::new(NUMBER_BUNDLE).unwrap();
    assert_eq!(
        crate::host::thaw_tjs_register(c"nfn".as_ptr(), bundle.as_ptr()),
        1
    );
    let sentinel = |name: &str| format!("{{\"$__thaw_non_finite$\":\"{name}\"}}");
    assert_eq!(
        typed_call("nfn::num", r#"[{"__thaw_tjs_num__":"NaN"}]"#).unwrap(),
        sentinel("NaN")
    );
    assert_eq!(
        typed_call("nfn::num", r#"[{"__thaw_tjs_num__":"Infinity"}]"#).unwrap(),
        sentinel("Infinity")
    );
    assert_eq!(
        typed_call("nfn::num", r#"[{"__thaw_tjs_num__":"-Infinity"}]"#).unwrap(),
        sentinel("-Infinity")
    );
    // finite numbers are unchanged
    assert_eq!(typed_call("nfn::num", "[1.5]").unwrap(), "1.5");
}

#[test]
fn typed_result_nested_non_finite_numbers_use_the_std_sentinel() {
    register_exit_package(
        "tjsnf2",
        "  exports.mk = function () { return { a: NaN, b: Infinity, c: -Infinity, ok: 1, l: [NaN, Infinity], n: { z: -Infinity } }; };",
    );
    let s = |name: &str| format!("{{\"$__thaw_non_finite$\":\"{name}\"}}");
    assert_eq!(
        typed_call("tjsnf2::mk", "[]").unwrap(),
        format!(
            r#"{{"a":{},"b":{},"c":{},"ok":1,"l":[{},{}],"n":{{"z":{}}}}}"#,
            s("NaN"),
            s("Infinity"),
            s("-Infinity"),
            s("NaN"),
            s("Infinity"),
            s("-Infinity"),
        )
    );
}

#[test]
fn typed_result_keeps_an_undefined_own_property_as_the_marker() {
    register_exit_package(
        "tjskeep",
        "  exports.mk = function () { return { a: 1, gone: undefined, n: { z: undefined }, l: [undefined, { y: undefined }] }; };",
    );
    let marker = r#"{"$__thaw_napi_undefined$":true}"#;
    assert_eq!(
        typed_call("tjskeep::mk", "[]").unwrap(),
        format!(r#"{{"a":1,"gone":{marker},"n":{{"z":{marker}}},"l":[null,{{"y":{marker}}}]}}"#)
    );
}

#[test]
fn typed_result_top_level_and_array_undefined_are_unchanged() {
    register_exit_package(
        "tjsku",
        "  exports.u = function () { return undefined; };\n  exports.a = function () { return [undefined, 1]; };",
    );
    assert_eq!(
        typed_call("tjsku::u", "[]").unwrap(),
        r#"{"$__thaw_napi_undefined$":true}"#
    );
    assert_eq!(typed_call("tjsku::a", "[]").unwrap(), "[null,1]");
}

#[test]
fn typed_arg_undefined_marker_round_trips_as_an_own_property() {
    register_exit_package(
        "tjsarg",
        "  exports.k = function (o) { return Object.keys(o).join() + ':' + (o.a === undefined); };",
    );
    assert_eq!(
        typed_call("tjsarg::k", r#"[{"a":{"$__thaw_napi_undefined$":true}}]"#).unwrap(),
        "\"a:true\""
    );
}

#[test]
fn async_result_keeps_an_undefined_own_property() {
    use crate::host::thaw_tjs_watch_promise;
    register_exit_package(
        "tjskpend",
        "  exports.later = function () { return new Promise(function (r) { globalThis.fireObj = r; }); };\n  exports.fire = function () { globalThis.fireObj({ gone: undefined, a: 1 }); };",
    );
    let marker = typed_call("\u{4}tjskpend::later", "[]").expect("pending marker");
    let id: i64 = marker
        .strip_prefix(r#"{"__thaw_tjs_pending__":"#)
        .and_then(|rest| rest.strip_suffix('}'))
        .expect("marker shape")
        .parse()
        .expect("handle id");
    SETTLED.with(|s| s.borrow_mut().clear());
    thaw_tjs_watch_promise(id, std::ptr::null_mut(), record_settle);
    typed_call("tjskpend::fire", "[]").expect("fire");
    // watches settle at the loop's turn, not inside the call
    crate::host::js_turn_hook();
    let marker = r#"{"$__thaw_napi_undefined$":true}"#;
    assert_eq!(
        SETTLED.with(|s| s.borrow().clone()),
        vec![(Some(format!(r#"{{"gone":{marker},"a":1}}"#)), None)]
    );
}

// ----- process.exit / exitCode across packages (host.rs terminate_process) -----

thread_local! {
    /// The status the exit hook received (the hook replaces `_exit` in these tests).
    static HOOK_EXIT: std::cell::Cell<Option<i32>> = const { std::cell::Cell::new(None) };
}

fn record_hook_exit(code: i32) {
    HOOK_EXIT.with(|c| c.set(Some(code)));
}

fn exit_hook_on() {
    HOOK_EXIT.with(|c| c.set(None));
    crate::host::set_exit_hook(Some(record_hook_exit));
}

/// Registers a package `name` whose entry module runs `body` (`exports` is in scope).
fn register_exit_package(name: &str, body: &str) {
    use crate::host::thaw_tjs_register;
    use std::ffi::CString;
    let bundle = format!(
        r#"module.exports = (function(require){{
var __thaw_bundle_factories = {{ "{name}/index.js": function(module, exports, require) {{
{body}
}}, }};
var __thaw_bundle_require_maps = {{ "{name}/index.js": {{}}, }};
var __thaw_bundle_entry_key = "{name}/index.js";
}})(globalThis.require);"#
    );
    let (name, source) = (CString::new(name).unwrap(), CString::new(bundle).unwrap());
    assert_eq!(thaw_tjs_register(name.as_ptr(), source.as_ptr()), 1);
}

#[test]
fn exit_from_another_package_uses_the_shared_exit_code() {
    register_exit_package(
        "xa",
        "exports.setCode = function () { process.exitCode = 9; };",
    );
    register_exit_package("xb", "exports.quit = function () { process.exit(); };");
    exit_hook_on();
    typed_call("xa::setCode", "[]").expect("setCode");
    assert!(typed_call("xb::quit", "[]").is_err());
    assert_eq!(HOOK_EXIT.with(std::cell::Cell::get), Some(9));
}

#[test]
fn exit_listener_in_another_realm_runs_with_the_exit_code() {
    register_exit_package(
        "ya",
        "process.on('exit', function (c) { globalThis.seen = c; });
         exports.seen = function () { return globalThis.seen; };",
    );
    register_exit_package("yb", "exports.quit = function () { process.exit(4); };");
    exit_hook_on();
    assert!(typed_call("yb::quit", "[]").is_err());
    assert_eq!(HOOK_EXIT.with(std::cell::Cell::get), Some(4));
    assert_eq!(typed_call("ya::seen", "[]"), Ok("4".to_string()));
}

#[test]
fn exit_inside_a_timer_terminates_the_event_loop() {
    use crate::host::thaw_tjs_run_event_loop;
    register_exit_package(
        "tm",
        "exports.arm = function () { setTimeout(function () { process.exit(7); }, 1); };",
    );
    exit_hook_on();
    typed_call("tm::arm", "[]").expect("arm");
    assert_eq!(thaw_tjs_run_event_loop(), 7);
    assert_eq!(HOOK_EXIT.with(std::cell::Cell::get), Some(7));
}

#[test]
fn exit_is_not_catchable_by_js_try_catch() {
    register_exit_package(
        "ct",
        "exports.guard = function () { try { process.exit(2); } catch (e) { globalThis.caught = 1; } };
         exports.caught = function () { return globalThis.caught === 1; };",
    );
    exit_hook_on();
    assert!(typed_call("ct::guard", "[]").is_err());
    assert_eq!(HOOK_EXIT.with(std::cell::Cell::get), Some(2));
    assert_eq!(typed_call("ct::caught", "[]"), Ok("false".to_string()));
}

#[test]
fn natural_end_returns_the_shared_exit_code() {
    use crate::host::thaw_tjs_run_event_loop;
    register_exit_package("nt", "exports.set = function () { process.exitCode = 5; };");
    typed_call("nt::set", "[]").expect("set");
    assert_eq!(thaw_tjs_run_event_loop(), 5);
}

#[test]
fn object_literal_anonymous_function_takes_its_key_as_name() {
    assert_eq!(
        one("var o = { describe: function(){}, go: () => 1, named: function inner(){}, paren: (function(){}), k: class {} }; console.log([o.describe.name, o.go.name, o.named.name, o.paren.name, o.k.name].join())"),
        "describe,go,inner,paren,k"
    );
    assert_eq!(
        one("var o = { describe: function(){} }; console.log(o.describe)"),
        "[Function: describe]"
    );
}

/// ES NamedEvaluation for identifier targets (var/let/const, `=`, `||=`, `&&=`, `??=`, destructuring
/// and parameter defaults). Expected values were recorded under Node 22.
#[test]
fn anonymous_functions_take_their_declaration_name() {
    assert_eq!(
        one("let a = function(){}; var b = () => 1; const c = class {}; var d = function named(){}; let q = (function(){}); console.log([a.name,b.name,c.name,d.name,q.name].join())"),
        "a,b,c,named,q"
    );
}

#[test]
fn anonymous_functions_take_their_assignment_name_for_identifier_targets_only() {
    assert_eq!(
        one("let e; e = function(){}; let f; f ||= () => 1; let h = null; h ??= class {}; let k; k ??= () => 2; let j = 1; j ||= () => 3; let g = 0; g &&= function(){}; let m = {}; m.p = function(){}; let r = (0, function(){}); let cc = true; let s = cc ? () => 1 : 2; console.log([e.name,f.name,h.name,k.name,j,typeof g,m.p.name,r.name,s.name].join())"),
        "e,f,h,k,1,number,,,"
    );
}

#[test]
fn anonymous_functions_take_their_destructuring_default_name() {
    assert_eq!(
        one("var {x = () => 1} = {}; var [y = class {}] = []; var {z: zz = function(){}} = {}; var {w = () => 2} = {}; var [u = function(){}] = [undefined]; var {v = () => 2} = {v: 7}; console.log([x.name,y.name,zz.name,w.name,u.name,v].join())"),
        "x,y,zz,w,u,7"
    );
}

#[test]
fn anonymous_functions_take_their_parameter_default_name() {
    assert_eq!(
        one("function par(a = () => 1, b = function(){}) { return [a.name, b.name].join(); } console.log(par())"),
        "a,b"
    );
}

#[test]
fn class_static_name_member_is_not_overwritten_by_the_binding_name() {
    assert_eq!(
        one("const K = class { static name = 'S'; }; let t = class { static name(){} }; let anon = class {}; console.log([K.name, typeof t.name, anon.name].join())"),
        "S,function,anon"
    );
}

#[test]
fn stdout_write_takes_typed_array_and_arraybuffer_bytes() {
    let mut it = Interp::new();
    let src = r#"
        process.stdout.write(Buffer.from('héllo\n'));
        process.stdout.write(new Uint8Array([104, 105, 10]));
        process.stdout.write(new Uint8Array([0, 104, 105, 10, 9]).subarray(1, 4));
        process.stdout.write(new Uint8Array([104, 105, 10]).buffer);
        process.stdout.write('text\n');
    "#;
    it.run_main(src)
        .unwrap_or_else(|_| panic!("script must run"));
    assert_eq!(it.out, vec!["héllo", "hi", "hi", "hi", "text"]);
}

#[test]
fn stdout_byte_write_calls_its_callback_after_the_sync_code() {
    let mut it = Interp::new();
    let src = r#"
        let order = [];
        process.stdout.write(Buffer.from('ok\n'), () => order.push('cb'));
        order.push('sync');
        process.on('exit', () => console.log('order=' + order.join(',')));
    "#;
    it.run_main(src)
        .unwrap_or_else(|_| panic!("script must run"));
    assert_eq!(it.out, vec!["ok", "order=sync,cb"]);
}

// ----- multi-package fairness (host.rs terminate loop time slices) -----

#[test]
fn package_with_endless_interval_does_not_starve_a_timer_in_another_package() {
    use crate::host::thaw_tjs_run_event_loop;
    // "rra" is registered first: before the fix it held the loop for its whole 2 s self-timeout, so "rrb" fired late
    register_exit_package(
        "rra",
        "exports.arm = function () { var t0 = Date.now();
         var t = setInterval(function () {
           if (process.exitCode === 3) clearInterval(t);
           else if (Date.now() - t0 > 2000) { clearInterval(t); process.exitCode = 99; } }, 1); };",
    );
    register_exit_package(
        "rrb",
        "exports.arm = function () { var t0 = Date.now();
         setTimeout(function () { process.exitCode = Date.now() - t0 < 1000 ? 3 : 98; }, 10); };",
    );
    typed_call("rra::arm", "[]").expect("arm a");
    typed_call("rrb::arm", "[]").expect("arm b");
    assert_eq!(thaw_tjs_run_event_loop(), 3);
}

#[test]
fn listening_server_shape_pending_work_does_not_starve_a_later_package() {
    use crate::host::thaw_tjs_run_event_loop;
    // a re-arming timer chain (the net pump shape) instead of an interval
    register_exit_package(
        "rsa",
        "exports.arm = function () { var t0 = Date.now();
         function pump() {
           if (process.exitCode === 3) return;
           if (Date.now() - t0 > 2000) { process.exitCode = 99; return; }
           setTimeout(pump, 1);
         }
         setTimeout(pump, 1); };",
    );
    register_exit_package(
        "rsb",
        "exports.arm = function () { var t0 = Date.now();
         setTimeout(function () { process.exitCode = Date.now() - t0 < 1000 ? 3 : 98; }, 10); };",
    );
    typed_call("rsa::arm", "[]").expect("arm a");
    typed_call("rsb::arm", "[]").expect("arm b");
    assert_eq!(thaw_tjs_run_event_loop(), 3);
}

#[test]
fn process_exit_in_a_later_package_ends_the_run_while_another_loops_forever() {
    use crate::host::thaw_tjs_run_event_loop;
    register_exit_package(
        "rxa",
        "exports.arm = function () { var t0 = Date.now();
         var t = setInterval(function () { if (Date.now() - t0 > 2000) clearInterval(t); }, 1);
         process.on('exit', function (c) { globalThis.seen = c; }); };
         exports.seen = function () { return globalThis.seen; };",
    );
    register_exit_package(
        "rxb",
        "exports.arm = function () { setTimeout(function () { process.exit(7); }, 10); };",
    );
    exit_hook_on();
    typed_call("rxa::arm", "[]").expect("arm a");
    typed_call("rxb::arm", "[]").expect("arm b");
    assert_eq!(thaw_tjs_run_event_loop(), 7);
    assert_eq!(HOOK_EXIT.with(std::cell::Cell::get), Some(7));
    assert_eq!(typed_call("rxa::seen", "[]"), Ok("7".to_string()));
}

#[test]
fn timers_within_a_package_keep_their_order_while_another_package_keeps_the_loop_busy() {
    use crate::host::thaw_tjs_run_event_loop;
    // "qtb" is registered first so it is sliced in front of "ptb" on every round
    register_exit_package(
        "qtb",
        "exports.arm = function () { var t0 = Date.now();
         var t = setInterval(function () { if (Date.now() - t0 > 60) clearInterval(t); }, 1); };",
    );
    register_exit_package(
        "ptb",
        "globalThis.log = [];
         exports.log = function () { return globalThis.log.join(); };
         exports.arm = function () {
           process.nextTick(function () { globalThis.log.push('tick'); });
           // wide gaps between distinct deadlines: a collector pause between two setTimeout calls must not reorder them
           setTimeout(function () { globalThis.log.push('t400'); }, 400);
           setTimeout(function () { globalThis.log.push('t10a'); }, 10);
           setTimeout(function () { globalThis.log.push('t10b'); }, 10);
           setTimeout(function () { globalThis.log.push('t200'); }, 200);
         };",
    );
    typed_call("qtb::arm", "[]").expect("arm q");
    typed_call("ptb::arm", "[]").expect("arm p");
    assert_eq!(thaw_tjs_run_event_loop(), 0);
    assert_eq!(
        typed_call("ptb::log", "[]"),
        Ok("\"tick,t10a,t10b,t200,t400\"".to_string())
    );
}

#[test]
fn promise_jobs_drain_between_timers_while_another_package_keeps_the_loop_busy() {
    use crate::host::thaw_tjs_run_event_loop;
    register_exit_package(
        "qpj",
        "exports.arm = function () { var t0 = Date.now();
         var t = setInterval(function () { if (Date.now() - t0 > 60) clearInterval(t); }, 1); };",
    );
    register_exit_package(
        "ppj",
        "globalThis.log = [];
         exports.log = function () { return globalThis.log.join(); };
         exports.arm = function () {
           setTimeout(function () { globalThis.log.push('a'); Promise.resolve().then(function () { globalThis.log.push('a micro'); }); }, 5);
           setTimeout(function () { globalThis.log.push('b'); Promise.resolve().then(function () { globalThis.log.push('b micro'); }); }, 200);
           setTimeout(function () { globalThis.log.push('c'); }, 400);
         };",
    );
    typed_call("qpj::arm", "[]").expect("arm q");
    typed_call("ppj::arm", "[]").expect("arm p");
    assert_eq!(thaw_tjs_run_event_loop(), 0);
    assert_eq!(
        typed_call("ppj::log", "[]"),
        Ok("\"a,a micro,b,b micro,c\"".to_string())
    );
}

#[test]
fn a_yielding_package_gets_no_early_before_exit_or_exit() {
    use crate::host::thaw_tjs_run_event_loop;
    // "qlv" keeps the loop busy so "elv" yields several times before its own 12 ms timer fires
    register_exit_package(
        "qlv",
        "exports.arm = function () { var t0 = Date.now();
         var t = setInterval(function () { if (Date.now() - t0 > 60) clearInterval(t); }, 1); };",
    );
    register_exit_package(
        "elv",
        "globalThis.b = 0; globalThis.e = 0;
         process.on('beforeExit', function () { globalThis.b++; });
         process.on('exit', function () { globalThis.e++; });
         exports.counts = function () { return globalThis.b + ',' + globalThis.e; };
         exports.arm = function () { setTimeout(function () {}, 12); };",
    );
    typed_call("qlv::arm", "[]").expect("arm q");
    typed_call("elv::arm", "[]").expect("arm e");
    assert_eq!(thaw_tjs_run_event_loop(), 0);
    assert_eq!(typed_call("elv::counts", "[]"), Ok("\"1,1\"".to_string()));
}

#[test]
fn a_realm_with_no_other_package_never_yields_its_slice() {
    // white-box: a slice end with no other loaded package must not yield, so the run is unchanged
    let mut it = Interp::new();
    it.run("setTimeout(function () { console.log('done'); }, 20);")
        .expect("schedules");
    it.slice_end = Some(std::time::Instant::now());
    assert_eq!(it.run_event_loop().expect("loop"), 0);
    assert!(!it.yielded);
    assert_eq!(it.out.join("|"), "done");
}

#[test]
fn not_callable_error_names_the_value_kind() {
    let mut it = Interp::new();
    let cases = [
        (Value::Undefined, "TypeError: undefined is not a function"),
        (
            Value::Null,
            "TypeError: object is not a function (value null)",
        ),
        (
            Value::str("abc"),
            "TypeError: string is not a function (value 'abc')",
        ),
    ];
    for (v, want) in cases {
        match it.call(&v, &Value::Undefined, &[]) {
            Err(Ctl::Throw(e)) => assert_eq!(it.to_str(&e).as_ref(), want),
            _ => panic!("expected a TypeError throw for {want}"),
        }
    }
}

#[test]
fn not_callable_error_names_the_constructor_of_an_object() {
    let mut it = Interp::new();
    let obj = it.run("({a: 1})").unwrap();
    match it.call(&obj, &Value::Undefined, &[]) {
        Err(Ctl::Throw(e)) => {
            let msg = it.to_str(&e).to_string();
            assert!(
                msg.starts_with("TypeError: object is not a function (constructor Object, value "),
                "{msg}"
            );
        }
        _ => panic!("expected a TypeError throw"),
    }
}

/// How long a test waits for an event loop that should end ("a platform job or timer leaked" otherwise): a
/// debug build run in parallel with the rest of the suite, a CI runner (`CI`) or `THAW_TEST_SLOW=1` get three
/// times `base_secs`. The bound stays finite, so a loop that really never ends still fails.
pub(crate) fn slow_test_deadline(base_secs: u64) -> std::time::Duration {
    let slow = cfg!(debug_assertions)
        || std::env::var_os("CI").is_some()
        || std::env::var_os("THAW_TEST_SLOW").is_some();
    std::time::Duration::from_secs(base_secs * if slow { 3 } else { 1 })
}

/// Runs the package setup and the event loop on a fresh thread (its own package table) and fails instead of
/// hanging when the loop never ends.
fn run_loop_or_fail(setup: impl FnOnce() + Send + 'static) -> i32 {
    use std::sync::mpsc::RecvTimeoutError;
    let (sender, receiver) = std::sync::mpsc::channel();
    std::thread::Builder::new()
        .stack_size(16 << 20)
        .spawn(move || {
            // tests that use this are about packages with a realm each
            crate::host::ONE_REALM_TEST.with(|m| m.set(Some(false)));
            setup();
            let _ = sender.send(crate::host::thaw_tjs_run_event_loop());
        })
        .expect("spawn");
    match receiver.recv_timeout(slow_test_deadline(20)) {
        Ok(code) => code,
        Err(RecvTimeoutError::Timeout) => {
            panic!("event loop did not end: a platform job or timer leaked")
        }
        Err(RecvTimeoutError::Disconnected) => panic!("package setup panicked"),
    }
}

/// Serializes every test that starts a zlib job or reads the process-wide zlib tables (`zlib::active()`): those
/// tables are shared by all threads, so a parallel test's pending job would otherwise leak into another's assertion.
/// Held for the whole test body; a poisoned lock (an earlier panic) is recovered so later tests still run.
pub(crate) static ZLIB_GLOBAL_TESTS: std::sync::Mutex<()> = std::sync::Mutex::new(());

pub(crate) fn zlib_global_guard() -> std::sync::MutexGuard<'static, ()> {
    // these tests are about realms of separate packages sharing one process-global table: keep a realm each
    crate::host::ONE_REALM_TEST.with(|m| m.set(Some(false)));
    ZLIB_GLOBAL_TESTS.lock().unwrap_or_else(|e| e.into_inner())
}

/// Owner package: starts one gzip job and sets exitCode 3 once its own poll collects the result.
const ZLIB_OWNER_BODY: &str = r#"exports.go = function () {
  var job = __thaw_zlib_async_start('compress', 'gzip', new Uint8Array(1 << 18), '');
  (function wait() {
    var done = JSON.parse(__thaw_zlib_async_poll());
    if (!done.some(function (d) { return d.handle === job; })) return setTimeout(wait, 1);
    var bytes = new Uint8Array(__thaw_zlib_async_take(job));
    process.exitCode = bytes.length > 0 && bytes[0] === 31 ? 3 : 4;
  })();
};"#;

/// Foreign package: polls the shared zlib table every turn (as a realm whose shim polls would) until the owner
/// sets exitCode 3, or gives up after 10 s with 99.
const ZLIB_FOREIGN_POLLER_BODY: &str = r#"exports.arm = function () { var t0 = Date.now(); var t = setInterval(function () {
  __thaw_zlib_async_poll();
  if (process.exitCode === 3) clearInterval(t);
  else if (Date.now() - t0 > 10000) { clearInterval(t); process.exitCode = 99; } }, 1); };"#;

#[test]
fn zlib_job_completes_when_another_package_polls_the_table_first() {
    let _zlib_guard = zlib_global_guard();
    let code = run_loop_or_fail(|| {
        register_exit_package("zfa", ZLIB_FOREIGN_POLLER_BODY);
        register_exit_package("zfo", ZLIB_OWNER_BODY);
        typed_call("zfa::arm", "[]").expect("arm");
        typed_call("zfo::go", "[]").expect("go");
    });
    assert_eq!(code, 3);
    assert!(!crate::zlib::active());
}

#[test]
fn zlib_jobs_are_delivered_once_each_to_their_owner_despite_a_foreign_poller() {
    let _zlib_guard = zlib_global_guard();
    // The owner starts two jobs; a foreign package polls the table; each owner callback must run exactly once.
    let owner = r#"exports.go = function () {
  var jobs = [__thaw_zlib_async_start('compress', 'gzip', new Uint8Array(1 << 18), ''),
              __thaw_zlib_async_start('compress', 'deflate', new Uint8Array(1 << 18), '')];
  var hits = 0;
  (function wait() {
    JSON.parse(__thaw_zlib_async_poll()).forEach(function (d) {
      if (jobs.indexOf(d.handle) >= 0) { hits++; __thaw_zlib_async_take(d.handle); }
    });
    if (hits < 2) return setTimeout(wait, 1);
    process.exitCode = hits === 2 ? 3 : 4;
  })();
};"#;
    let code = run_loop_or_fail(move || {
        register_exit_package("zgp", ZLIB_FOREIGN_POLLER_BODY);
        register_exit_package("zgo", owner);
        typed_call("zgp::arm", "[]").expect("arm");
        typed_call("zgo::go", "[]").expect("go");
    });
    assert_eq!(code, 3);
    assert!(!crate::zlib::active());
}

#[test]
fn zlib_chain_with_a_pending_net_connect_in_another_package_ends() {
    let _zlib_guard = zlib_global_guard();
    // "tnb" (registered first) polls the zlib table and lives 100 ms; "tna" connects a loopback socket and runs a
    // gzip round trip whose second job starts inside the first job's callback, then tears everything down.
    let owner = r#"exports.go = function () {
  var l = __thaw_net_listen('127.0.0.1', 0).split(':');
  var op = __thaw_net_connect_start('127.0.0.1', Number(l[2]));
  var conn = null, acc = null, input = new Uint8Array(1 << 16);
  function job(operation, format, bytes, next) {
    var h = __thaw_zlib_async_start(operation, format, bytes, '');
    (function wait() {
      var done = JSON.parse(__thaw_zlib_async_poll()).filter(function (d) { return d.handle === h; });
      if (!done.length) return setTimeout(wait, 1);
      if (!done[0].ok) { process.exitCode = 6; return; }
      next(new Uint8Array(__thaw_zlib_async_take(h)));
    })();
  }
  (function connect() {
    if (!conn) { var r = __thaw_async_poll(op); if (r === 'pending') return setTimeout(connect, 1); conn = r.split(':'); }
    if (!acc) { var a = __thaw_net_poll_accept(Number(l[1])); if (a === 'err:pending') return setTimeout(connect, 1); acc = a.split(':'); }
    __thaw_net_write(Number(conn[1]), Buffer.from('ping').toString('hex'));
    job('compress', 'gzip', input, function (packed) {
      job('decompress', 'gzip', packed, function (plain) {
        process.exitCode = plain.length === input.length ? 0 : 7;
        __thaw_net_destroy(Number(conn[1]));
        __thaw_net_destroy(Number(acc[1]));
        __thaw_net_close_listener(Number(l[1]));
      });
    });
  })();
};"#;
    let code = run_loop_or_fail(move || {
        register_exit_package(
            "tnb",
            "exports.arm = function () { var t0 = Date.now(); var t = setInterval(function () {
               __thaw_zlib_async_poll();
               if (Date.now() - t0 > 100) clearInterval(t); }, 1); };",
        );
        register_exit_package("tna", owner);
        typed_call("tnb::arm", "[]").expect("arm");
        typed_call("tna::go", "[]").expect("go");
    });
    assert_eq!(code, 0);
    assert!(!crate::zlib::active());
}

#[test]
fn zlib_job_is_collected_only_by_the_realm_that_started_it() {
    let _zlib_guard = zlib_global_guard();
    let mut owner = Interp::new();
    let mut other = Interp::new();
    owner
        .run("globalThis.h = __thaw_zlib_async_start('compress', 'deflate', new Uint8Array([1, 2, 3]), '');")
        .unwrap_or_else(|_| panic!("start"));
    other
        .run("console.log(__thaw_zlib_async_poll());")
        .unwrap_or_else(|_| panic!("foreign poll"));
    assert_eq!(other.out.last().map(String::as_str), Some("[]"));
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
    loop {
        owner
            .run("console.log(__thaw_zlib_async_poll());")
            .unwrap_or_else(|_| panic!("owner poll"));
        let line = owner.out.last().cloned().unwrap_or_default();
        if line.contains("\"ok\":true") {
            break;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "owner never saw its job finish"
        );
        std::thread::sleep(std::time::Duration::from_millis(1));
    }
    owner
        .run("console.log(__thaw_zlib_async_take(h).byteLength);")
        .unwrap_or_else(|_| panic!("take"));
    let size: usize = owner.out.last().and_then(|l| l.parse().ok()).unwrap_or(0);
    assert!(size > 0, "deflate result must be non-empty");
    assert!(!crate::zlib::active());
}

/// The registry shim's zlib hook shape: one job table per realm, and a collected result with no waiting callback is
/// taken so it cannot stay in DONE (keeps `zlib::active()` true for every package).
const ZLIB_SHIM_HOOK: &str = r#"
var jobs = globalThis.__thaw_zlib_jobs || (globalThis.__thaw_zlib_jobs = new Map());
var prev = globalThis.__thaw_poll_platform_events;
globalThis.__thaw_poll_platform_events = function () {
  if (prev) prev();
  JSON.parse(__thaw_zlib_async_poll()).forEach(function (r) {
    var j = jobs.get(r.handle);
    if (!j) { __thaw_zlib_async_take(r.handle); return; }
    jobs.delete(r.handle);
    j(r.ok ? new Uint8Array(__thaw_zlib_async_take(r.handle)) : null);
  });
};
function zjob(op, bytes, cb) { jobs.set(__thaw_zlib_async_start(op, 'gzip', bytes, ''), cb); }
"#;

/// Loopback listen + connect + accept, polled with setTimeout; calls `then(l, conn, acc)` once accepted.
const NET_OPEN_BODY: &str = r#"
function netOpen(then) {
  var l = __thaw_net_listen('127.0.0.1', 0).split(':');
  var op = __thaw_net_connect_start('127.0.0.1', Number(l[2]));
  var conn = null, acc = null;
  (function connect() {
    if (!conn) { var r = __thaw_async_poll(op); if (r === 'pending') return setTimeout(connect, 1); conn = r.split(':'); }
    if (!acc) { var a = __thaw_net_poll_accept(Number(l[1])); if (a === 'err:pending') return setTimeout(connect, 1); acc = a.split(':'); }
    then(l, conn, acc);
  })();
}
"#;

#[test]
fn zlib_hook_gzip_callback_with_net_write_destroy_close_ends() {
    let _zlib_guard = zlib_global_guard();
    let owner = format!(
        "{ZLIB_SHIM_HOOK}{NET_OPEN_BODY}\n{}",
        r#"exports.go = function () {
  netOpen(function (l, conn, acc) {
    var t = setInterval(function () {}, 2);
    zjob('compress', new Uint8Array(256 << 10).fill(97), function (packed) {
      zjob('decompress', packed, function (plain) {
        __thaw_net_write(Number(conn[1]), Buffer.from('x').toString('hex'));
        queueMicrotask(function () {
          process.exitCode = plain && plain.length === 256 << 10 ? 0 : 5;
          clearInterval(t);
          __thaw_net_destroy(Number(conn[1]));
          __thaw_net_destroy(Number(acc[1]));
          __thaw_net_close_listener(Number(l[1]));
        });
      });
    });
  });
};"#
    );
    let code = run_loop_or_fail(move || {
        register_exit_package(
            "t8b",
            "exports.arm = function () { var t0 = Date.now(); var t = setInterval(function () {
               if (Date.now() - t0 > 100) clearInterval(t); }, 1); };",
        );
        register_exit_package("t8a", &owner);
        typed_call("t8b::arm", "[]").expect("arm");
        typed_call("t8a::go", "[]").expect("go");
    });
    assert_eq!(code, 0);
    assert!(!crate::zlib::active());
}

#[test]
fn zlib_owner_and_net_in_separate_packages_end() {
    let _zlib_guard = zlib_global_guard();
    let net = format!(
        "{NET_OPEN_BODY}\n{}",
        r#"exports.arm = function () { netOpen(function (l, conn, acc) {
  setTimeout(function () {
    __thaw_net_destroy(Number(conn[1]));
    __thaw_net_destroy(Number(acc[1]));
    __thaw_net_close_listener(Number(l[1]));
  }, 300);
}); };"#
    );
    let zlib = format!(
        "{ZLIB_SHIM_HOOK}\n{}",
        r#"exports.go = function () {
  zjob('compress', new Uint8Array(1 << 20).fill(98), function (packed) {
    zjob('decompress', packed, function (plain) { process.exitCode = plain ? 0 : 5; });
  });
};"#
    );
    let code = run_loop_or_fail(move || {
        register_exit_package("t9n", &net);
        register_exit_package("t9z", &zlib);
        typed_call("t9n::arm", "[]").expect("arm");
        typed_call("t9z::go", "[]").expect("go");
    });
    assert_eq!(code, 0);
    assert!(!crate::zlib::active());
}

#[test]
fn zlib_hook_without_registered_job_does_not_leak_done() {
    let _zlib_guard = zlib_global_guard();
    // A result whose handle is in no callback table (a second shim instance) must still be taken, or DONE keeps
    // `zlib::active()` true and the loop never ends.
    let body = format!(
        "{ZLIB_SHIM_HOOK}\n{}",
        "exports.go = function () { globalThis.h = __thaw_zlib_async_start('compress', 'gzip', new Uint8Array(1 << 16), ''); };"
    );
    let code = run_loop_or_fail(move || {
        register_exit_package("t8m", &body);
        typed_call("t8m::go", "[]").expect("go");
    });
    assert_eq!(code, 0);
    assert!(!crate::zlib::active());
}

#[test]
fn zlib_active_for_ignores_foreign_realm_jobs() {
    let _zlib_guard = zlib_global_guard();
    let mut owner = Interp::new();
    let other = Interp::new();
    owner
        .run("globalThis.h = __thaw_zlib_async_start('compress', 'gzip', new Uint8Array([1, 2, 3]), '');")
        .unwrap_or_else(|_| panic!("start"));
    assert!(crate::zlib::active_for(owner.realm_id));
    assert!(!crate::zlib::active_for(other.realm_id));
    assert!(crate::zlib::active());
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
    loop {
        owner
            .run("console.log(__thaw_zlib_async_poll());")
            .unwrap_or_else(|_| panic!("poll"));
        if owner.out.last().is_some_and(|l| l.contains("\"ok\":true")) {
            break;
        }
        assert!(std::time::Instant::now() < deadline, "job never finished");
        std::thread::sleep(std::time::Duration::from_millis(1));
    }
    // finished but not yet taken: still the owner's pending work
    assert!(crate::zlib::active_for(owner.realm_id));
    owner
        .run("__thaw_zlib_async_take(h);")
        .unwrap_or_else(|_| panic!("take"));
    assert!(!crate::zlib::active_for(owner.realm_id));
}

// TJ84: a Timeout/Immediate created in one package realm must be clearable from another.

/// A one-module bundle named `prefix` (the factory key is `{prefix}/index.js`), as `MINI` does.
fn tj84_bundle(prefix: &str, body: &str) -> std::ffi::CString {
    std::ffi::CString::new(format!(
        "module.exports = (function(require){{\nvar __thaw_bundle_factories = {{\n\"{prefix}/index.js\": function(module, exports, require, requireAsync, __filename, __dirname, __thaw_require) {{\n{body}\n}},\n}};\nvar __thaw_bundle_require_maps = {{ \"{prefix}/index.js\": {{}}, }};\nvar __thaw_bundle_entry_key = \"{prefix}/index.js\";\n}})(globalThis.require);"
    ))
    .unwrap()
}

/// Run `f` on a fresh thread (its own package table); a hang or a panic in `f` fails instead of blocking.
fn tj84_guarded(f: impl FnOnce() + Send + 'static) {
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        f();
        let _ = tx.send(());
    });
    assert!(
        matches!(rx.recv_timeout(slow_test_deadline(10)), Ok(())),
        "hang (the timer was not cleared) or panic in the guarded body"
    );
}

fn tj84_register(name: &str, body: &str) {
    use crate::host::thaw_tjs_register;
    let bundle = tj84_bundle(name, body);
    let name = std::ffi::CString::new(name).unwrap();
    assert_eq!(thaw_tjs_register(name.as_ptr(), bundle.as_ptr()), 1);
}

fn tj84_export(path: &str) -> u64 {
    use crate::host::thaw_tjs_get_global;
    let f = thaw_tjs_get_global(std::ffi::CString::new(path).unwrap().as_ptr());
    assert!(f > 0, "{path}");
    f as u64
}

/// Call the handle `f` with `args` (a wire JSON string) and return the result handle.
fn tj84_call(f: u64, args: &str) -> u64 {
    use crate::host::thaw_tjs_call_handle_handle_graph_args_result;
    let args = std::ffi::CString::new(args).unwrap();
    let r = thaw_tjs_call_handle_handle_graph_args_result(f, args.as_ptr(), false);
    assert!(r.error.is_null(), "call failed");
    r.value
}

/// Call `f` with the one argument `handle` (kept alive for the call).
fn tj84_call_with_handle(f: u64, handle: u64) -> u64 {
    use crate::host::thaw_tjs_retain_handle;
    thaw_tjs_retain_handle(handle as i64);
    tj84_call(
        f,
        &format!(r#"{{"root":{{"r":0}},"nodes":[{{"a":[{{"r":1}}]}},{{"hdl":{handle}}}]}}"#),
    )
}

const TJ84_EMPTY_ARGS: &str = r#"{"root":{"r":0},"nodes":[{"a":[]}]}"#;

const TJ84_A: &str = "exports.start = function () { globalThis.__n = 0; return setInterval(function () { globalThis.__n++; }, 1); };\n\
exports.startTimeout = function () { return setTimeout(function () { globalThis.__fired = true; }, 50); };\n\
exports.startImmediate = function () { return setImmediate(function () { globalThis.__fired = true; }); };\n\
exports.fired = function () { return globalThis.__fired === true; };";

const TJ84_B: &str = "exports.stop = function (t) { clearInterval(t); };\n\
exports.stopTimeout = function (t) { clearTimeout(t); };\n\
exports.stopImmediate = function (t) { clearImmediate(t); };\n\
exports.noise = function () { setTimeout(function () { globalThis.__noise = true; }, 1); };\n\
exports.noisy = function () { return globalThis.__noise === true; };";

#[test]
fn tj84_clear_interval_from_another_package_ends_the_loop() {
    use crate::host::thaw_tjs_run_event_loop;
    tj84_guarded(|| {
        tj84_register("a", TJ84_A);
        tj84_register("b", TJ84_B);
        let handle = tj84_call(tj84_export("a::start"), TJ84_EMPTY_ARGS);
        tj84_call_with_handle(tj84_export("b::stop"), handle);
        assert_eq!(thaw_tjs_run_event_loop(), 0);
    });
}

#[test]
fn tj84_id_collision_does_not_clear_a_foreign_timer() {
    use crate::host::{thaw_tjs_handle_to_string, thaw_tjs_run_event_loop};
    tj84_guarded(|| {
        tj84_register("a", TJ84_A);
        tj84_register("b", TJ84_B);
        // a live timer in b, then the interval in a: both would have taken the same per-realm id
        tj84_call(tj84_export("b::noise"), TJ84_EMPTY_ARGS);
        let handle = tj84_call(tj84_export("a::start"), TJ84_EMPTY_ARGS);
        tj84_call_with_handle(tj84_export("b::stop"), handle);
        assert_eq!(thaw_tjs_run_event_loop(), 0);
        let noisy = tj84_call(tj84_export("b::noisy"), TJ84_EMPTY_ARGS);
        let text = unsafe { std::ffi::CStr::from_ptr(thaw_tjs_handle_to_string(noisy)) };
        assert_eq!(text.to_str().unwrap(), "true", "b's timer was removed");
    });
}

#[test]
fn tj84_clear_timeout_and_immediate_across_packages() {
    use crate::host::{thaw_tjs_handle_to_string, thaw_tjs_run_event_loop};
    tj84_guarded(|| {
        tj84_register("a", TJ84_A);
        tj84_register("b", TJ84_B);
        let timeout = tj84_call(tj84_export("a::startTimeout"), TJ84_EMPTY_ARGS);
        let immediate = tj84_call(tj84_export("a::startImmediate"), TJ84_EMPTY_ARGS);
        tj84_call_with_handle(tj84_export("b::stopTimeout"), timeout);
        tj84_call_with_handle(tj84_export("b::stopImmediate"), immediate);
        assert_eq!(thaw_tjs_run_event_loop(), 0);
        let fired = tj84_call(tj84_export("a::fired"), TJ84_EMPTY_ARGS);
        let text = unsafe { std::ffi::CStr::from_ptr(thaw_tjs_handle_to_string(fired)) };
        assert_eq!(
            text.to_str().unwrap(),
            "false",
            "a cleared callback still ran"
        );
    });
}

// TJ85: ref/unref/hasRef/refresh on a Timeout/Immediate created in another package realm.

const TJ85_B: &str = "exports.unref = function (t) { t.unref(); };\n\
exports.ref = function (t) { t.ref(); };\n\
exports.hasRef = function (t) { return t.hasRef(); };\n\
exports.refresh = function (t) { return t.refresh() === t; };";

/// The string form of a result handle.
fn tj85_text(handle: u64) -> String {
    use crate::host::thaw_tjs_handle_to_string;
    let text = unsafe { std::ffi::CStr::from_ptr(thaw_tjs_handle_to_string(handle)) };
    text.to_str().unwrap().to_string()
}

#[test]
fn tj85_foreign_unref_interval_ends_the_loop() {
    use crate::host::thaw_tjs_run_event_loop;
    tj84_guarded(|| {
        tj84_register("a", TJ84_A);
        tj84_register("b", TJ85_B);
        let handle = tj84_call(tj84_export("a::start"), TJ84_EMPTY_ARGS);
        tj84_call_with_handle(tj84_export("b::unref"), handle);
        assert_eq!(thaw_tjs_run_event_loop(), 0);
    });
}

#[test]
fn tj85_has_ref_tracks_a_foreign_unref_and_ref() {
    use crate::host::thaw_tjs_run_event_loop;
    tj84_guarded(|| {
        tj84_register("a", TJ84_A);
        tj84_register("b", TJ85_B);
        let handle = tj84_call(tj84_export("a::start"), TJ84_EMPTY_ARGS);
        let has_ref = tj84_export("b::hasRef");
        assert_eq!(tj85_text(tj84_call_with_handle(has_ref, handle)), "true");
        tj84_call_with_handle(tj84_export("b::unref"), handle);
        assert_eq!(tj85_text(tj84_call_with_handle(has_ref, handle)), "false");
        tj84_call_with_handle(tj84_export("b::ref"), handle);
        assert_eq!(tj85_text(tj84_call_with_handle(has_ref, handle)), "true");
        tj84_call_with_handle(tj84_export("b::unref"), handle);
        assert_eq!(thaw_tjs_run_event_loop(), 0);
    });
}

#[test]
fn tj85_foreign_ref_after_unref_keeps_the_timer_alive() {
    use crate::host::{thaw_tjs_handle_to_string, thaw_tjs_run_event_loop};
    tj84_guarded(|| {
        tj84_register("a", TJ84_A);
        tj84_register("b", TJ85_B);
        let handle = tj84_call(tj84_export("a::startTimeout"), TJ84_EMPTY_ARGS);
        tj84_call_with_handle(tj84_export("b::unref"), handle);
        tj84_call_with_handle(tj84_export("b::ref"), handle);
        assert_eq!(thaw_tjs_run_event_loop(), 0);
        let fired = tj84_call(tj84_export("a::fired"), TJ84_EMPTY_ARGS);
        let text = unsafe { std::ffi::CStr::from_ptr(thaw_tjs_handle_to_string(fired)) };
        assert_eq!(
            text.to_str().unwrap(),
            "true",
            "re-ref'd timeout did not run"
        );
    });
}

#[test]
fn tj85_foreign_unref_timeout_does_not_block_the_loop() {
    use crate::host::{thaw_tjs_handle_to_string, thaw_tjs_run_event_loop};
    tj84_guarded(|| {
        tj84_register("a", TJ84_A);
        tj84_register("b", TJ85_B);
        let handle = tj84_call(tj84_export("a::startTimeout"), TJ84_EMPTY_ARGS);
        tj84_call_with_handle(tj84_export("b::unref"), handle);
        assert_eq!(thaw_tjs_run_event_loop(), 0);
        let fired = tj84_call(tj84_export("a::fired"), TJ84_EMPTY_ARGS);
        let text = unsafe { std::ffi::CStr::from_ptr(thaw_tjs_handle_to_string(fired)) };
        assert_eq!(text.to_str().unwrap(), "false", "unref'd timeout ran");
    });
}

#[test]
fn tj85_immediate_variants() {
    use crate::host::{thaw_tjs_handle_to_string, thaw_tjs_run_event_loop};
    tj84_guarded(|| {
        tj84_register("a", TJ84_A);
        tj84_register("b", TJ85_B);
        let handle = tj84_call(tj84_export("a::startImmediate"), TJ84_EMPTY_ARGS);
        let has_ref = tj84_export("b::hasRef");
        assert_eq!(tj85_text(tj84_call_with_handle(has_ref, handle)), "true");
        tj84_call_with_handle(tj84_export("b::unref"), handle);
        assert_eq!(tj85_text(tj84_call_with_handle(has_ref, handle)), "false");
        tj84_call_with_handle(tj84_export("b::ref"), handle);
        assert_eq!(tj85_text(tj84_call_with_handle(has_ref, handle)), "true");
        assert_eq!(thaw_tjs_run_event_loop(), 0);
        let fired = tj84_call(tj84_export("a::fired"), TJ84_EMPTY_ARGS);
        let text = unsafe { std::ffi::CStr::from_ptr(thaw_tjs_handle_to_string(fired)) };
        assert_eq!(
            text.to_str().unwrap(),
            "true",
            "re-ref'd immediate did not run"
        );
    });
}

#[test]
fn tj85_foreign_refresh_returns_the_timeout_and_keeps_it_alive() {
    use crate::host::{thaw_tjs_handle_to_string, thaw_tjs_run_event_loop};
    tj84_guarded(|| {
        tj84_register("a", TJ84_A);
        tj84_register("b", TJ85_B);
        let handle = tj84_call(tj84_export("a::startTimeout"), TJ84_EMPTY_ARGS);
        let refreshed = tj84_call_with_handle(tj84_export("b::refresh"), handle);
        assert_eq!(
            tj85_text(refreshed),
            "true",
            "refresh did not return the timeout"
        );
        assert_eq!(thaw_tjs_run_event_loop(), 0);
        let fired = tj84_call(tj84_export("a::fired"), TJ84_EMPTY_ARGS);
        let text = unsafe { std::ffi::CStr::from_ptr(thaw_tjs_handle_to_string(fired)) };
        assert_eq!(
            text.to_str().unwrap(),
            "true",
            "refreshed timeout did not run"
        );
    });
}

#[test]
fn tj85_foreign_unref_does_not_touch_the_local_timer_in_the_caller() {
    use crate::host::{thaw_tjs_handle_to_string, thaw_tjs_run_event_loop};
    tj84_guarded(|| {
        let b_body = format!("{TJ84_B}\n{TJ85_B}");
        tj84_register("a", TJ84_A);
        tj84_register("b", &b_body);
        // a live ref'd timer owned by b, then a's interval: b's unref targets a's id
        tj84_call(tj84_export("b::noise"), TJ84_EMPTY_ARGS);
        let handle = tj84_call(tj84_export("a::start"), TJ84_EMPTY_ARGS);
        tj84_call_with_handle(tj84_export("b::unref"), handle);
        assert_eq!(thaw_tjs_run_event_loop(), 0);
        let noisy = tj84_call(tj84_export("b::noisy"), TJ84_EMPTY_ARGS);
        let text = unsafe { std::ffi::CStr::from_ptr(thaw_tjs_handle_to_string(noisy)) };
        assert_eq!(text.to_str().unwrap(), "true", "b's timer was affected");
    });
}

#[test]
fn slowbuffer_is_a_global_function_returning_a_sized_buffer() {
    assert_eq!(
        one("console.log(typeof SlowBuffer, SlowBuffer(4).length, SlowBuffer(4) instanceof Buffer, Buffer.isBuffer(SlowBuffer(2)))"),
        "function 4 true true"
    );
}

#[test]
fn slowbuffer_prototype_is_buffer_prototype_and_validates_size() {
    assert_eq!(
        one("console.log(SlowBuffer.prototype === Buffer.prototype, typeof SlowBuffer.prototype.toString);
             try { SlowBuffer('4'); } catch (e) { console.log(e.name, e.code); }"),
        "true function|TypeError ERR_INVALID_ARG_TYPE"
    );
}

#[test]
fn slowbuffer_is_exposed_through_the_buffer_module_shape() {
    // Same object shape as the registry `buffer` builtin (basic.rs): {Buffer, SlowBuffer, ...} from globals.
    assert_eq!(
        one("var require = function (n) { if (n === 'buffer') return { Buffer: globalThis.Buffer, SlowBuffer: globalThis.SlowBuffer }; throw new Error('Cannot find module ' + n); };
             console.log(require('buffer').SlowBuffer === SlowBuffer, require('buffer').Buffer === Buffer);"),
        "true true"
    );
}

#[test]
fn buffer_equal_constant_time_load_shape_does_not_throw() {
    // buffer-equal-constant-time reads `require('buffer').SlowBuffer.prototype.equal` at module load, then
    // installs a comparator; the comparator here mirrors its byte-wise equality check.
    assert_eq!(
        one("var require = function (n) { if (n === 'buffer') return { Buffer: globalThis.Buffer, SlowBuffer: globalThis.SlowBuffer }; throw new Error('Cannot find module ' + n); };
             var B = require('buffer').SlowBuffer;
             var origSlowBufEqual = B.prototype.equal;
             function bufferEq(a, b) {
               if (!Buffer.isBuffer(a) || !Buffer.isBuffer(b) || a.length !== b.length) return false;
               var c = 0;
               for (var i = 0; i < a.length; i++) c |= a[i] ^ b[i];
               return c === 0;
             }
             console.log(typeof origSlowBufEqual, bufferEq(Buffer.from('secret'), Buffer.from('secret')), bufferEq(Buffer.from('secret'), Buffer.from('secrex')));"),
        "undefined true false"
    );
}

/// Bundle whose `shape`/`view`/`buf` report how a tagged `Bytes` argument was revived.
const BYTES_REVIVE: &str = r#"module.exports = (function(require){
var __thaw_bundle_factories = {
"r/index.js": function(module, exports, require) {
  exports.shape = function (v) { return Object.prototype.toString.call(v) + "," + (v instanceof ArrayBuffer) + "," + (v instanceof Uint8Array) + "," + v.byteLength; };
  exports.view = function (v) { return Object.prototype.toString.call(v) + "," + (v instanceof DataView) + "," + v.byteLength + "," + v.getUint8(0); };
  exports.buf = function (v) { return Buffer.isBuffer(v) + "," + v.length; };
},
};
var __thaw_bundle_require_maps = { "r/index.js": {}, };
var __thaw_bundle_entry_key = "r/index.js";
})(globalThis.require);"#;

/// `{"__thaw_tjs_bytes__": {"k": kind, "b64": ...}}` for `data`; `kind: None` omits `k`.
fn tj93_bytes_arg_kind(kind: Option<&str>, data: &[u8]) -> String {
    use base64::Engine as _;
    let b64 = base64::engine::general_purpose::STANDARD.encode(data);
    match kind {
        Some(k) => format!(r#"{{"__thaw_tjs_bytes__":{{"k":"{k}","b64":"{b64}"}}}}"#),
        None => format!(r#"{{"__thaw_tjs_bytes__":{{"b64":"{b64}"}}}}"#),
    }
}

#[test]
fn tj93_array_buffer_kind_node_revives_as_array_buffer() {
    use std::ffi::CString;
    let bundle = CString::new(BYTES_REVIVE).unwrap();
    assert_eq!(
        crate::host::thaw_tjs_register(c"tj93ab".as_ptr(), bundle.as_ptr()),
        1
    );
    assert_eq!(
        typed_call(
            "tj93ab::shape",
            &format!("[{}]", tj93_bytes_arg_kind(Some("ArrayBuffer"), &[1, 2, 3]))
        )
        .unwrap(),
        "\"[object ArrayBuffer],true,false,3\""
    );
}

#[test]
fn tj93_data_view_kind_node_revives_as_data_view() {
    use std::ffi::CString;
    let bundle = CString::new(BYTES_REVIVE).unwrap();
    assert_eq!(
        crate::host::thaw_tjs_register(c"tj93dv".as_ptr(), bundle.as_ptr()),
        1
    );
    assert_eq!(
        typed_call(
            "tj93dv::view",
            &format!("[{}]", tj93_bytes_arg_kind(Some("DataView"), &[1, 2, 3]))
        )
        .unwrap(),
        "\"[object DataView],true,3,1\""
    );
}

#[test]
fn tj93_unknown_or_missing_kind_still_revives_as_buffer() {
    use std::ffi::CString;
    let bundle = CString::new(BYTES_REVIVE).unwrap();
    assert_eq!(
        crate::host::thaw_tjs_register(c"tj93bf".as_ptr(), bundle.as_ptr()),
        1
    );
    assert_eq!(
        typed_call(
            "tj93bf::buf",
            &format!("[{}]", tj93_bytes_arg_kind(None, &[1, 2, 3]))
        )
        .unwrap(),
        "\"true,3\""
    );
    assert_eq!(
        typed_call(
            "tj93bf::buf",
            &format!("[{}]", tj93_bytes_arg_kind(Some("Weird"), &[1, 2, 3]))
        )
        .unwrap(),
        "\"true,3\""
    );
}

// P4 guards: `this` resolution must match the JS spec before and after the per-scope `this` field.

#[test]
fn this_method_call_and_sloppy_nested_default_to_global() {
    assert_eq!(
        one("var o = { v: 7, m() { return this.v; }, n() { return function () { return this === globalThis; }(); } }; console.log(o.m(), o.n());"),
        "7 true"
    );
}

#[test]
fn this_getter_callback_thisarg_and_super_method() {
    assert_eq!(
        one("var o = { _v: 2, get v() { return this._v * 2; } }; console.log(o.v, [1].map(function () { return this; }, o)[0] === o);"),
        "4 true"
    );
    assert_eq!(
        one("class P { who() { return this.n; } } class Q extends P { n = 'q'; who() { return super.who() + '!'; } } console.log(new Q().who());"),
        "q!"
    );
}

#[test]
fn arrow_this_is_lexical_through_nested_arrows() {
    assert_eq!(
        one("var o = { v: 1, m() { var a = () => () => this.v; return a()(); } }; var p = { v: 2 }; console.log(o.m.call(p), (() => this)() === this);"),
        "2 true"
    );
    assert_eq!(
        one("var o = { n: 3, m() { var r = []; for (let i = 0; i < this.n; i++) r.push(() => this.n + i); return r.map(f => f()).join(); } }; console.log(o.m());"),
        "3,4,5"
    );
}

#[test]
fn class_field_initializers_and_static_this() {
    assert_eq!(
        one("class C { x = 5; y = this.x + 1; f = () => this.y; static s = this.name; } var c = new C(); console.log(c.x, c.y, c.f(), C.s);"),
        "5 6 6 C"
    );
}

#[test]
fn class_strict_method_extraction_this_is_undefined() {
    assert_eq!(
        one("class D { m() { return this; } } var m = new D().m; console.log(m() === undefined);"),
        "true"
    );
}

#[test]
fn class_derived_constructor_this_after_super() {
    assert_eq!(
        one("class A { constructor() { this.a = 1; } } class B extends A { constructor() { super(); this.b = this.a + 1; } } var b = new B(); console.log(b.a, b.b, b instanceof B);"),
        "1 2 true"
    );
}

#[test]
fn this_with_statement_does_not_resolve_this_as_a_property() {
    // `this` is not an identifier reference: a `with` object's `this` property must not shadow it.
    // `with` needs sloppy code, so the body runs inside `new Function`.
    assert_eq!(
        one(
            r#"console.log(new Function("var o = { m: 1 }; var t = { id: 3, get() { with (o) { return this.id; } } }; return t.get();")());"#
        ),
        "3"
    );
    assert_eq!(
        one(
            r#"console.log(new Function("var w = { this: 99 }; var u = { r() { with (w) { return this === u; } } }; return u.r();")());"#
        ),
        "true"
    );
}

#[test]
fn this_bound_call_apply() {
    assert_eq!(
        one("function f(a) { return [this.k, a].join(); } var o = { k: 'K' }; console.log(f.call(o, 1), f.apply(o, [2]), f.bind(o, 3)());"),
        "K,1 K,2 K,3"
    );
    assert_eq!(
        one("function f(a) { return [this.k, a].join(); } var g = f.bind({ k: 'K' }); console.log(g.call({ k: 'X' }, 4));"),
        "K,4"
    );
}

#[test]
fn this_global_sloppy_vs_strict_and_null_receiver() {
    assert_eq!(
        one("function sl() { return this; } function st() { 'use strict'; return this; } console.log(sl() === globalThis, st() === undefined, sl.call(null) === globalThis);"),
        "true true true"
    );
}

#[test]
fn this_eval_and_new_function_global() {
    assert_eq!(
        one("console.log(new Function('return this')() === globalThis);"),
        "true"
    );
}

#[test]
fn generator_this_in_body_and_yield() {
    assert_eq!(
        one("var o = { v: 4, *g() { yield this.v; yield this === o; } }; console.log([...o.g()].join(','));"),
        "4,true"
    );
}

#[test]
fn async_method_this_survives_await() {
    let (out, _) = main_run(
        "var o = { v: 5, async m() { await null; return this.v; } };
         o.m().then(v => console.log('async', v));",
    );
    assert_eq!(out.join("|"), "async 5");
}

/// Like `run`, but parsed as a sloppy-mode script (for `with`).
fn run_sloppy(src: &str) -> Vec<String> {
    let mut it = Interp::new();
    match it.run_sloppy(src) {
        Ok(_) => std::mem::take(&mut it.out),
        Err(Ctl::Throw(v)) => {
            let mut out = it.out.clone();
            out.push(format!("Uncaught {}", it.to_str(&v)));
            out
        }
        Err(_) => vec!["stray completion".into()],
    }
}

// Guard tests for read-modify-write on identifiers (`i++`, `x += n`, `x = x op y`). They pin the
// observable semantics the fast path must keep; expectations were checked against Node.

#[test]
fn rmw_scope_with_global_and_undeclared_targets() {
    assert_eq!(
        run("var i=0; i++; ++i; i--; console.log(i, i++ + ++i);"),
        vec!["1 4"]
    );
    assert_eq!(
        run_sloppy("var o={x:1}; with(o){ x++; x+=5; } console.log(o.x);"),
        vec!["7"]
    );
    assert_eq!(
        run("globalThis.g1=1; g1++; g1 += 1; console.log(g1, globalThis.g1);"),
        vec!["3 3"]
    );
    assert_eq!(run("u = 5; u++; console.log(u);"), vec!["6"]);
    assert_eq!(
        run("try { zz += 1 } catch(e) { console.log(e.name, e.message) }"),
        vec!["ReferenceError zz is not defined"]
    );
}

#[test]
fn rmw_closure_sees_updates_and_read_happens_before_rhs() {
    assert_eq!(
        run("function f(){ var n=1; var g=()=>n; n++; n+=2; return g(); } console.log(f());"),
        vec!["4"]
    );
    assert_eq!(
        run("var k=0; var inc=()=>k++; inc(); inc(); console.log(k);"),
        vec!["2"]
    );
    // the left operand is read before the right-hand side runs, so the write back wins
    assert_eq!(
        run("var x=1; function s(){ x=10; return 1;} x += s(); console.log(x);"),
        vec!["2"]
    );
    assert_eq!(
        run("var x2=1; function s2(){ x2=10; return 1;} x2 = x2 + s2(); console.log(x2);"),
        vec!["2"]
    );
    assert_eq!(run("var y=1; y += (y = 5); console.log(y);"), vec!["6"]);
}

#[test]
fn rmw_const_assignments_throw_and_keep_value() {
    assert_eq!(
        run(
            "const c=1; try { c++ } catch(e){ console.log(e.message) } try { c += 1 } catch(e){ console.log(e.message) } try { c = c + 1 } catch(e){ console.log(e.message) } console.log(c);"
        ),
        vec![
            "Assignment to constant variable.",
            "Assignment to constant variable.",
            "Assignment to constant variable.",
            "1"
        ]
    );
}

#[test]
fn rmw_bigint_and_mixing_errors() {
    assert_eq!(
        run("let b=5n; b++; b += 2n; b = b * 2n; console.log(String(b), typeof b);"),
        vec!["16 bigint"]
    );
    assert_eq!(
        run("let m=1; try { m += 2n } catch(e) { console.log(e.name, e.message) }"),
        vec!["TypeError Cannot mix BigInt and other types, use explicit conversions"]
    );
}

#[test]
fn rmw_operator_coercions_and_postfix_results() {
    assert_eq!(
        run("let s3='a'; s3 += 'b'; s3 += 1; console.log(s3); let n3=1; n3 = n3 + '2'; console.log(n3);"),
        vec!["ab1", "12"]
    );
    assert_eq!(
        run("var oo={valueOf(){ return 7 }}; var q=1; q += oo; console.log(q);"),
        vec!["8"]
    );
    assert_eq!(
        run("let o2={valueOf(){return 7}}; let p=o2++; console.log(p, o2); let pp=++o2; console.log(pp);"),
        vec!["7 8", "9"]
    );
    assert_eq!(
        run("let st='5'; st++; console.log(st, typeof st); let st2='5'; let r2=st2--; console.log(r2, st2);"),
        vec!["6 number", "5 4"]
    );
    assert_eq!(
        run("let un; un++; console.log(un); let nul=null; let rn=nul++; console.log(rn, nul);"),
        vec!["NaN", "0 1"]
    );
    assert_eq!(run("let t=true; t+=1; console.log(t);"), vec!["2"]);
    assert_eq!(
        run("let d=7; d /= 2; d %= 2; d *= 3; d -= 0.5; console.log(d);"),
        vec!["4"]
    );
    assert_eq!(
        run("let z=1; z/=0; console.log(z); z=-1; z%=0; console.log(z); let nz=0; nz *= -1; console.log(Object.is(nz,-0));"),
        vec!["Infinity", "NaN", "true"]
    );
    assert_eq!(
        run("let a1=1; let b1='3'; a1 = a1 * b1; console.log(a1); let nan=NaN; nan = nan < 1; console.log(nan);"),
        vec!["3", "false"]
    );
}

#[test]
fn construct_new_target_is_the_constructor_for_functions_and_classes() {
    assert_eq!(
        one("function F(){ this.nt = new.target; } class C { constructor(){ this.nt = new.target; } } class D extends C {} console.log(new F().nt === F, new C().nt === C, new D().nt === D, F.call({}) === undefined)"),
        "true true true true"
    );
}

#[test]
fn reflect_construct_new_target_picks_the_instance_prototype() {
    assert_eq!(
        one("function F(){ this.nt = new.target; } function Alt(){} Alt.prototype = { tag: 'alt' }; var r = Reflect.construct(F, [], Alt); console.log(Object.getPrototypeOf(r) === Alt.prototype, r.nt === Alt, r.tag)"),
        "true true alt"
    );
    assert_eq!(
        one("function Alt(){} Alt.prototype = Object.create(Map.prototype); var m = Reflect.construct(Map, [], Alt); console.log(m instanceof Alt, m.set(1, 2) === m, m.get(1))"),
        "true true 2"
    );
}

#[test]
fn proxy_construct_trap_receives_new_target() {
    assert_eq!(
        one("var F = function(){ this.k = 1; }; var seen; var P = new Proxy(F, { construct(t, a, nt) { seen = nt; return Reflect.construct(t, a, nt); } }); var o = new P(); console.log(seen === P, o.k, o instanceof F)"),
        "true 1 true"
    );
    assert_eq!(
        one("class F2 { constructor(){ this.nt = new.target; } } var P2 = new Proxy(F2, {}); console.log(new P2().nt === P2)"),
        "true"
    );
}

#[test]
fn derived_class_over_proxy_construct_trap_result_uses_its_get_prototype_of_trap() {
    assert_eq!(
        one("var P = new Proxy(function(){}, { construct(t, a, nt) { return new Proxy({}, { getPrototypeOf() { return nt.prototype; } }); } }); class D extends P {} console.log(new D() instanceof D)"),
        "true"
    );
}

#[test]
fn derived_class_over_proxy_construct_trap_gets_derived_new_target() {
    assert_eq!(
        one("var F = function(){ this.k = 1; }; var seen; var P = new Proxy(F, { construct(t, a, nt) { seen = nt; return Reflect.construct(t, a, nt); } }); class D extends P {} var d = new D(); console.log(seen === D, d.k, Object.getPrototypeOf(d) === D.prototype, d instanceof D)"),
        "true 1 true true"
    );
    assert_eq!(
        one("var F = function(){ this.k = 1; }; var seen; var P = new Proxy(F, { construct(t, a, nt) { seen = nt; return Reflect.construct(t, a, nt); } }); class D extends P { constructor() { super(); this.z = 2; } } var d = new D(); console.log(seen === D, d.k, d.z)"),
        "true 1 2"
    );
}

#[test]
fn bound_function_constructs_its_target_with_bound_arguments() {
    assert_eq!(
        one("function F(a, b){ this.s = a + b; this.isF = new.target === F; } var B = F.bind(null, 2); var o = new B(3); console.log(o.s, o.isF, o instanceof F)"),
        "5 true true"
    );
}

#[test]
fn new_target_is_undefined_for_plain_calls_and_subclassed_builtins_keep_prototype() {
    assert_eq!(
        one("function F(){ return new.target === undefined } console.log(F(), new F() instanceof F)"),
        "true true"
    );
    assert_eq!(
        one("class A extends Array {} class M extends Map {} var a = new A(); a.push(1); console.log(a instanceof A, a.length, new M() instanceof M, new M().size)"),
        "true 1 true 0"
    );
}

#[test]
fn derived_class_over_proxy_trap_result_object_is_adopted() {
    assert_eq!(
        one("var F = function(){ this.k = 1; }; var P = new Proxy(F, { construct(t, a, nt) { return { q: 9 }; } }); class D extends P {} var d = new D(); console.log(d.q, d.k, d instanceof D)"),
        "9 undefined false"
    );
}

#[test]
fn call_guard_closure_capture_and_param_shadowing() {
    assert_eq!(
        one("function mk(a){ return function(){ a++; return a; }; } var c = mk(5); c(); console.log(c(), mk(1)())"),
        "7 2"
    );
    assert_eq!(
        one("function s(a){ var a; return a } function t(a){ function a(){} return typeof a } function d(a, a){ return a } console.log(s(5), t(5), d(1, 2))"),
        "5 function 2"
    );
}

#[test]
fn call_guard_arguments_length_and_values() {
    assert_eq!(
        one("function f(){ return arguments.length + ':' + [].slice.call(arguments).join('-') } console.log(f(), f(1, 2, 3))"),
        "0: 3:1-2-3"
    );
    assert_eq!(
        one("function g(a){ return arguments.length } console.log(g(), g(1, 2, 3, 4, 5, 6))"),
        "0 6"
    );
}

#[test]
fn call_guard_default_and_rest_params_with_arguments() {
    assert_eq!(
        one("function f(a, b = a + 1, ...r){ return [a, b, r.length, arguments.length].join() } console.log(f(1), f(1, 5, 6, 7))"),
        "1,2,0,1 1,5,2,4"
    );
}

#[test]
fn call_guard_recursion_depth_range_error_then_recovers() {
    let src = "function r(n){ return r(n + 1); } try { r(0) } catch (e) { console.log(e instanceof RangeError, e.message) }
      const g = (n) => g(n + 1); try { g(0) } catch (e) { console.log('arrow', e instanceof RangeError) }
      class K { m(n){ return this.m(n + 1) } } try { new K().m(0) } catch (e) { console.log('method', e.message) }
      function fib(n){ return n < 2 ? n : fib(n - 1) + fib(n - 2) } console.log(fib(10));";
    let out = std::thread::Builder::new()
        .stack_size(64 << 20)
        .spawn(move || one(src))
        .unwrap()
        .join()
        .unwrap();
    assert_eq!(
        out,
        "true Maximum call stack size exceeded|arrow true|method Maximum call stack size exceeded|55"
    );
}

#[test]
fn call_guard_construct_bound_and_this() {
    assert_eq!(
        one("function P(a, b){ this.s = a + b } var Q = P.bind(null, 1); console.log(new P(3, 4).s, Q.call(null, 5) === undefined)"),
        "7 true"
    );
    assert_eq!(
        one("var o = { v: 3, get d(){ return this.v * 2 }, m(k){ return this.v + k } }; console.log(o.d, o.m(1), o.m.call({ v: 10 }, 1))"),
        "6 4 11"
    );
}

#[test]
fn call_guard_class_constructor_and_methods() {
    assert_eq!(
        one("class A { constructor(x){ this.x = x } get y(){ return this.x + 1 } static mk(...a){ return new A(a.length) } } console.log(A.mk(1, 2, 3).x, new A(4).y)"),
        "3 5"
    );
}

#[test]
fn call_guard_generator_and_async_params() {
    assert_eq!(
        one("function* g(a, ...r){ yield a; yield r.length; } console.log([...g(7, 8, 9)].join())"),
        "7,2"
    );
    let (out, _) = main_run(
        "async function h(a = 2){ return a * 3 }
         (async () => {
           console.log(await h(), await h(5), await h(undefined, 1));
         })();",
    );
    assert_eq!(out.join("|"), "6 15 6");
}

#[test]
fn call_guard_deadline_interrupts_recursive_calls() {
    let src = include_str!("../../thaw-registry/src/registry/builtins/system/vm_context.js").to_string() + "
      function f(n){ return n < 0 ? 0 : f(n - 1) }
      try { runInThisContext('while (true) { f(3) }', { timeout: 30 }); } catch (e) { console.log(e.code, e.message); }
      console.log(runInThisContext('f(5)'));";
    assert_eq!(
        one(&src),
        "ERR_SCRIPT_EXECUTION_TIMEOUT Script execution timed out after 30ms|0"
    );
}

// `s += x` appends in place only for a uniquely owned string; these pin the JS value semantics the
// in-place path must keep (aliasing, re-entrancy, const/TDZ/with, surrogates, flag, key uses).
#[test]
fn str_append_keeps_aliases_and_closures_unchanged() {
    assert_eq!(
        one(r"var a='x'.repeat(300); var b=a; a+='y'; console.log(a.length, b.length)"),
        "301 300"
    );
    assert_eq!(
        one(
            r"var a2='x'.repeat(300); var arr=[a2]; a2+='y'; console.log(arr[0].length, a2.length)"
        ),
        "300 301"
    );
    assert_eq!(
        one(
            r"function mk(){ var s='x'.repeat(300); var f=function(){return s.length}; s+='y'; return f; } console.log(mk()())"
        ),
        "301"
    );
    assert_eq!(
        one(r"var s='ab'.repeat(150); s+=s; console.log(s.length, s.slice(-3))"),
        "600 bab"
    );
    assert_eq!(
        one(r"var s='x'.repeat(300); var r = (s += 'a'); console.log(r.length, r === s)"),
        "301 true"
    );
}

#[test]
fn str_append_rhs_reentrancy_and_object_rhs() {
    assert_eq!(
        one(r"var s='x'.repeat(300); s += (s = 'q', 'z'); console.log(s.length, s.slice(-1))"),
        "301 z"
    );
    assert_eq!(
        one(
            r"var s='x'.repeat(300); function f(){ s += 'k'; return 'z'; } s += f(); console.log(s.length, s.slice(-2))"
        ),
        "301 xz"
    );
    assert_eq!(
        one(
            r"var s='x'.repeat(300); s += {toString(){ s='q'; return 'T'}}; console.log(s.length, s.slice(-1))"
        ),
        "301 T"
    );
}

#[test]
fn str_append_const_tdz_and_with_targets() {
    assert_eq!(
        one(
            r"const c='x'.repeat(300); try { c += 'y' } catch(e) { console.log(e.name, c.length) }"
        ),
        "TypeError 300"
    );
    assert_eq!(
        one(r"try { q += 'a'; let q = 'x'.repeat(300); } catch (e) { console.log(e.name) }"),
        "ReferenceError"
    );
    assert_eq!(
        one(r"var g = 'x'.repeat(300); g += 'y'; console.log(g.length, g.slice(-2))"),
        "301 xy"
    );
}

#[test]
fn str_append_with_target_in_sloppy_script() {
    let mut it = Interp::new();
    assert!(it
        .run_sloppy(r"var w = {s: 'x'.repeat(300)}; var s = 'o'; with (w) { s += 'y'; } console.log(w.s.length, s)")
        .is_ok());
    assert_eq!(it.out.join("|"), "301 o");
}

#[test]
fn str_append_keeps_surrogate_seams_paired() {
    assert_eq!(
        one(
            r"var x0 = 'x'.repeat(300) + '\uD83D'; x0 += '\uDE00'; console.log(x0.length, x0.codePointAt(300).toString(16), x0.charCodeAt(301))"
        ),
        "302 1f600 56832"
    );
    assert_eq!(
        one(
            r"var t='x'.repeat(300)+'\uD83D'; t+='a'; console.log(t.length, t.charCodeAt(300), t.charCodeAt(301))"
        ),
        "302 55357 97"
    );
    assert_eq!(
        one(r"var u='\uD83D'; u+='\uDE00'; console.log(u.length, u.codePointAt(0).toString(16))"),
        "2 1f600"
    );
}

#[test]
fn str_append_ascii_flag_follows_the_contents() {
    assert_eq!(
        one(
            r"var s5='a'.repeat(300); console.log(s5.indexOf('a'), s5.length); s5 += 'é'; s5 += 'z'; console.log(s5.length, s5.indexOf('é'), s5.indexOf('z'), s5.charAt(300), s5.slice(299, 302), s5.charCodeAt(300), s5.lastIndexOf('a'))"
        ),
        "0 300|302 300 301 é aéz 233 299"
    );
    assert_eq!(
        one(
            r"var t5='b'.repeat(300); t5+='c'; t5+='d'; console.log(t5.indexOf('d'), t5.charAt(301), t5.length, /d$/.test(t5))"
        ),
        "301 d 302 true"
    );
}

#[test]
fn str_append_result_works_as_map_json_regexp_and_key() {
    assert_eq!(
        one(
            r"var k=''; for (var i=0;i<100;i++) k+='ab'; k += 'c'; var m=new Map(); m.set(k,1); var lit='ab'.repeat(100)+'c'; console.log(m.get(lit), m.has(k), ({[lit]: 5})[k], JSON.parse(JSON.stringify({v:k})).v === k, /^(ab)+c$/.test(k), k.length)"
        ),
        "1 true 5 true true 201"
    );
    assert_eq!(
        one(
            r"var o={}; var kk='ab'.repeat(100); kk += 'c'; o[kk]=7; console.log(Object.keys(o)[0].length, o['ab'.repeat(100)+'c'], new Set([kk, 'ab'.repeat(100)+'c']).size, kk.split('c').length, kk === 'ab'.repeat(100)+'c')"
        ),
        "201 7 1 2 true"
    );
}

#[test]
fn str_build_prepend_and_binary_add_forms() {
    assert_eq!(
        one(r"var p=''; for(var i2=0;i2<300;i2++){ p = 'x' + p; } console.log(p.length)"),
        "300"
    );
    assert_eq!(
        one(r"var q2='x'.repeat(300); q2 = q2 + 'y'; console.log(q2.length, q2.slice(-1))"),
        "301 y"
    );
}

#[test]
fn str_append_in_a_loop_copies_only_when_promoting() {
    let mut it = Interp::new();
    let base = crate::jsstr::copies_made();
    assert!(it
        .run(r"var s=''; for (var i=0;i<100000;i++) s+='ab'; console.log(s.length)")
        .is_ok());
    assert_eq!(it.out.join("|"), "200000");
    // 128 appends build the sub-256-byte Plain string (one copy each); after promotion to a Buf the
    // 1e5-append loop copies nothing. A copy per append would make this ~1e5.
    let copies = crate::jsstr::copies_made() - base;
    assert!(copies <= 130, "copies: {copies}");
}

// ----- a non-iterable object in destructuring, for...of, spread is a catchable TypeError (not unsupported) -----

#[test]
fn non_iterable_object_in_destructuring_for_of_and_spread_throws_type_error() {
    assert_eq!(
        one("function t(g) { try { g(); return 'no'; } catch (e) { return e.name + ':' + (e instanceof TypeError) + ':' + e.message; } }
             function f() {}
             console.log(
               t(function () { var [a] = {}; }),
               t(function () { for (var x of {}) {} }),
               t(function () { f(...{}); }),
               t(function () { [...{}]; })
             );"),
        "TypeError:true:value is not iterable TypeError:true:value is not iterable TypeError:true:Spread syntax requires ...iterable[Symbol.iterator] to be a function TypeError:true:value is not iterable"
    );
}

#[test]
fn int32_bitwise_table_matches_js() {
    // expected values generated with node 22
    assert_eq!(
        one("console.log(-1.5|0, 4294967295.5|0, 2147483648|0, 4294967296|0, 4294967297|0, -2147483649|0, 1e20|0, 1e300|0, NaN|0, Infinity|0, -Infinity|0, -0|0, 3000000000>>>0, -1>>>0, 1<<31, 1<<32, 1<<-1, 5>>>32, -8>>1, 0xd1310ba6^0x243f6a88, ~5, ~~3.7, ~NaN)"),
        "-1 -1 -2147483648 0 1 2147483647 1661992960 0 0 0 0 0 3000000000 4294967295 -2147483648 1 -2147483648 5 -4 -183606994 -6 3 -1"
    );
    assert_eq!(
        one("console.log(-0.9|0, 2.5^0, -2.5>>>0, 4294967295>>>0, 9007199254740993|0, 1e19|0, -1e19|0, 1e-300|0, 2**53|0, (2**53+2)>>>0, 0.5<<1, 1.99>>>0)"),
        "0 2 4294967294 4294967295 0 -1981284352 1981284352 0 0 2 0 1"
    );
    assert_eq!(
        one("console.log(7 >> 33, -1 << 31, 1 >>> 0, 0xffffffff|0, -1 >>> 31, 255 ^ -1, 1.5 & 3.9, -7 >> 1, -7 >>> 1)"),
        "3 -2147483648 1 -1 1 -256 1 -4 2147483644"
    );
}

#[test]
fn bitwise_coercion_and_slow_path_still_apply() {
    assert_eq!(
        one("console.log(({valueOf(){return 6}})&3, '7'|0, true|2, null^5, (1n & 1n) === 1n, (6n << 2n) === 24n)"),
        "2 7 3 5 true true"
    );
    assert_eq!(
        one("try { 2n | 1 } catch (e) { console.log(e instanceof TypeError) }"),
        "true"
    );
}

#[test]
fn compound_number_ops_match_js() {
    assert_eq!(
        one("let n=1; n += 2; n ^= 0xff; n <<= 3; n >>>= 1; console.log(n)"),
        "1008"
    );
    assert_eq!(
        one("let x=1; x += (x = 10, 5); let y=1; y ^= (y=10, 5); console.log(x, y)"),
        "6 4"
    );
    assert_eq!(
        one("var a=[1,2,3]; var i=1; a[i] ^= 7; a[i] <<= 2; console.log(a[1])"),
        "20"
    );
    assert_eq!(
        one("var t=new Int32Array(2); t[0]=2147483647; t[0] += 1; t[1] |= 5; t[1] >>= 1; console.log(t[0], t[1])"),
        "-2147483648 2"
    );
    assert_eq!(
        one("let g=5; g %= 3; g -= 0.5; let h = 2**31; h |= 0; let k = 3; k >>>= -1; let e=2; e **= 3; console.log(g, h, k, e)"),
        "1.5 -2147483648 0 8"
    );
}

#[test]
fn compound_non_number_operands_take_generic_path() {
    assert_eq!(
        one("var s='a'; s += 1; let o={valueOf(){return 2}}; let o2=1; o2 += o; let b=1n; b += 2n; console.log(s, o2, b === 3n)"),
        "a1 3 true"
    );
    assert_eq!(
        one("let z = '5'; z ^= 1; let w = '6'; w *= 2; let q = true; q |= 2; console.log(z, w, q)"),
        "4 12 3"
    );
    assert_eq!(
        one("try { let u=3; u <<= 1n } catch (e) { console.log(e instanceof TypeError) }"),
        "true"
    );
}

#[test]
fn compound_bitwise_on_const_still_throws() {
    assert_eq!(
        one("const c=1; try { c |= 1 } catch (e) { console.log(e instanceof TypeError, e.message) }"),
        "true Assignment to constant variable."
    );
}

// ----- hinted reads (hints.rs). Unit tests run with the oracle on: every hinted read is checked
// against the by-name lookup. Expected values match node unless a comment says Thaw differs.

/// Like `one`, for sloppy-mode scripts (`with`, `delete x`, `var arguments` need them).
fn one_sloppy(src: &str) -> String {
    run_sloppy_lines(src).join("|")
}

fn run_sloppy_lines(src: &str) -> Vec<String> {
    let mut it = Interp::new();
    let _ = it.run_sloppy(src);
    std::mem::take(&mut it.out)
}

#[test]
fn ident_hint_records_and_hits_in_loops() {
    let mut it = Interp::new();
    let _ = it.run("let s = 0; function f(a) { return a + 1 } for (let i = 0; i < 50; i++) s += f(i); console.log(s)");
    assert_eq!(it.out, vec!["1275".to_string()]);
    assert!(
        it.ident_hints.iter().any(|c| c.get() != 0),
        "no hint was recorded"
    );
}

#[test]
fn ident_hint_shadow_declared_after_record() {
    // the closure's first call runs before `let x` (its TDZ: a ReferenceError, as in node); once declared it sees `L<i>`
    assert_eq!(
        one("let x = 'g'; const out = []; for (let i = 0; i < 3; i++) { const c = () => x; try { out.push(c()) } catch (e) { out.push(e.name) } let x = 'L' + i; out.push(c()); } console.log(out.join(','))"),
        "ReferenceError,L0,ReferenceError,L1,ReferenceError,L2"
    );
}

#[test]
fn ident_hint_closure_per_iteration_bindings() {
    assert_eq!(
        one("const fs = []; for (let i = 0; i < 3; i++) fs.push(() => i); const vs = []; for (var j = 0; j < 3; j++) vs.push(() => j); console.log(fs.map(f => f()).join(), vs.map(f => f()).join())"),
        "0,1,2 3,3,3"
    );
}

#[test]
fn ident_hint_same_function_called_repeatedly() {
    assert_eq!(
        one("let k = 1; function f(a) { const t = a * 2; return t + k } let s = 0; for (let i = 0; i < 5; i++) s += f(i); k = 100; for (let i = 0; i < 5; i++) s += f(i); console.log(s)"),
        "545"
    );
}

#[test]
fn ident_hint_var_hoisting_and_redeclare() {
    assert_eq!(
        one("function h(c) { const out = []; out.push(typeof w); if (c) { var w = 'x'; } var w = 'y'; out.push(w); return out.join(); } const r = []; for (let i = 0; i < 3; i++) r.push(h(i % 2)); console.log(r.join('|'))"),
        "undefined,y|undefined,y|undefined,y"
    );
}

#[test]
fn ident_hint_function_hoisting_and_block_functions() {
    assert_eq!(
        run("console.log(early()); function early() { return 'H' } const r = []; for (let i = 0; i < 3; i++) { { function g() { return 'blk' + i } } r.push(g()); } console.log(r.join())"),
        vec!["H".to_string(), "blk0,blk1,blk2".to_string()]
    );
}

#[test]
fn ident_hint_named_function_expression_self_binding() {
    assert_eq!(
        one("const fact = function f(n) { return n <= 1 ? 1 : n * f(n - 1) }; const self = function g(g) { return g }; const s = []; for (let i = 1; i <= 5; i++) s.push(fact(i)); s.push(self(7), self(8)); console.log(s.join())"),
        "1,2,6,24,120,7,8"
    );
}

#[test]
fn ident_hint_arguments_as_local() {
    assert_eq!(
        run_sloppy_lines("function a1(p) { const r = [arguments[0]]; var arguments = 'loc'; r.push(arguments); return r.join(); } function a2() { return arguments.length } const out = []; for (let i = 0; i < 2; i++) { out.push(a1(i + 10)); out.push(a2(1, 2, 3)); } console.log(out.join('|'))"),
        vec!["10,loc|3|11,loc|3".to_string()]
    );
}

#[test]
fn ident_hint_catch_param_shadowing() {
    assert_eq!(
        one("let e = 'outer'; const out = []; function peek() { return e } for (let i = 0; i < 2; i++) { try { throw i } catch (e) { out.push(e, peek()) } out.push(e) } console.log(out.join())"),
        "0,outer,outer,1,outer,outer"
    );
}

#[test]
fn ident_hint_class_field_and_static_reads() {
    assert_eq!(
        one("let k = 'K'; class A { static s = k; f = k; static m() { return k } } const out = []; for (let i = 0; i < 2; i++) { out.push(new A().f, A.s, A.m()); k = 'J'; } console.log(out.join())"),
        "K,K,K,J,K,J"
    );
}

#[test]
fn ident_hint_read_before_let_is_in_the_tdz() {
    // an early read of a block-level `let` is in its TDZ (a ReferenceError, as in node), not the outer binding
    assert_eq!(
        one("let x = 'o'; const out = []; for (let i = 0; i < 2; i++) { out.push(x); let x = 'i' + i; out.push(x); } console.log(out.join())"),
        "Uncaught ReferenceError: Cannot access 'x' before initialization"
    );
}

#[test]
fn ident_hint_with_gains_and_loses_name() {
    assert_eq!(
        one_sloppy("var x = 'g'; const obj = {}; const out = []; function getx() { return x } const o2 = { x: 'W' }; out.push(getx()); with (o2) { out.push(getx(), x) } with (obj) { for (let i = 0; i < 4; i++) { if (i === 1) obj.x = 'w'; if (i === 2) delete obj.x; out.push(x); } } out.push(getx()); console.log(out.join())"),
        "g,g,W,g,w,g,g,g"
    );
}

#[test]
fn ident_hint_delete_implicit_global_between_reads() {
    assert_eq!(
        one_sloppy("function rd() { try { return zz } catch (e) { return 'RE' } } function rd2() { return zz2 } const out = []; zz = 1; out.push(rd()); out.push(rd()); delete zz; out.push(rd()); zz = 2; out.push(rd()); a1 = 1; a2 = 2; a3 = 3; zz2 = 'z'; out.push(rd2()); delete a2; out.push(rd2()); console.log(out.join())"),
        "1,1,RE,2,z,z"
    );
}

#[test]
fn ident_hint_over_16_vars_uses_hash_index() {
    let decls: Vec<String> = (0..20).map(|i| format!("var v{i} = {i};")).collect();
    let src = format!(
        "function big() {{ {} let s = 0; for (let i = 0; i < 3; i++) {{ s += v0 + v5 + v17 + v19 + i; }} return s; }} console.log(big());",
        decls.join(" ")
    );
    assert_eq!(one(&src), "126");
}

#[test]
fn ident_hint_generator_reads_across_yields() {
    assert_eq!(
        one("const k = 10; function* gen() { let t = 0; for (let i = 0; i < 3; i++) { t += k + i; yield t; } } const out = []; for (const v of gen()) out.push(v); let kk = 1; function* g2() { for (let i = 0; i < 3; i++) { yield kk; kk++; } } for (const v of g2()) out.push(v); console.log(out.join())"),
        "10,21,33,1,2,3"
    );
}

#[test]
fn ident_hint_async_reads_across_awaits() {
    let (out, code) = main_run(
        "let base = 5; async function step(i) { await null; return base + i } async function main2() { const out = []; for (let i = 0; i < 3; i++) { out.push(await step(i)); base++; } console.log(out.join()); } main2();",
    );
    assert_eq!(out, vec!["5,7,9".to_string()]);
    assert_eq!(code, 0);
}

#[test]
fn ident_hint_recursion_reads_per_frame() {
    assert_eq!(
        one("function fib(n) { return n < 2 ? n : fib(n - 1) + fib(n - 2) } function depth(n) { const t = n; return n ? depth(n - 1) + t : 0 } console.log(fib(15), depth(20))"),
        "610 210"
    );
}

#[test]
fn ident_hint_same_function_node_under_different_parents() {
    assert_eq!(
        one("function outer(v) { let x = v; return function () { return x } } const f1 = outer(1), f2 = outer(2), f3 = outer(3); const out = []; for (let i = 0; i < 2; i++) out.push(f1(), f2(), f3()); console.log(out.join())"),
        "1,2,3,1,2,3"
    );
}

#[test]
fn ident_hint_typeof_and_numeric_rmw_paths() {
    assert_eq!(
        one("let n = 2; let s = 0; const out = []; for (let i = 0; i < 4; i++) { s += n * 1.5; s = s + n; out.push(typeof missing9); } console.log(s, out[3], typeof n)"),
        "20 undefined number"
    );
}

#[test]
fn ident_hint_deep_scope_chain_over_hop_limit() {
    // 300 nested lexical blocks: the read of `x` is 300 hops away, beyond what a hint can store.
    let open: String = (0..300).map(|i| format!("{{ let a{i} = {i};")).collect();
    let close = "}".repeat(300);
    let src = format!(
        "let x = 'deep'; const out = []; for (let r = 0; r < 2; r++) {{ {open} out.push(x); {close} }} console.log(out.join())"
    );
    assert_eq!(one(&src), "deep,deep");
}

#[test]
fn ident_hint_new_function_bodies_grow_table_boundedly() {
    let mut it = Interp::new();
    let _ = it.run("let s = 0; for (let i = 0; i < 100000; i++) { s += new Function('a', 'return a + 1')(i); } console.log(s)");
    assert_eq!(it.out, vec!["5000050000".to_string()]);
    assert!(
        it.ident_hints.len() < 1_000_000,
        "hint table grew to {}",
        it.ident_hints.len()
    );
}

#[test]
fn ident_hint_mask_invariant_after_many_declarations() {
    let mut it = Interp::new();
    let _ = it.run_sloppy("let a = 1; const b = 2; var c = 3; function d() {} class E {} for (const f of [1]) {} try { throw 1 } catch (g) {} switch (1) { case 1: let h = 1; } x9 = 4; delete x9; with ({ y: 1 }) { y } (function () { var q = 1; let r = 2; function s() {} return q + r; })(); console.log(a + b + c);");
    assert_eq!(it.out, vec!["6".to_string()]);
    it.global.check_mask_invariant();
}

#[test]
fn ident_hint_strict_and_sloppy_functions() {
    assert_eq!(
        one("var x = 'g'; function s1() { 'use strict'; return x } function s2() { return x } const out = []; for (let i = 0; i < 3; i++) out.push(s1(), s2()); console.log(out.join())"),
        "g,g,g,g,g,g"
    );
}

#[test]
fn ident_hint_vm_context_sandbox_mutation() {
    let src = format!(
        "{}\nconst sb = {{ x: 'a', out: [] }}; const ctx = createContext(sb); runInContext(\"function rd() {{ return x }} out.push(rd()); x = 'b'; out.push(rd());\", ctx); sb.x = 'c'; runInContext(\"out.push(rd()); out.push(typeof rd);\", ctx); console.log(sb.out.join());",
        include_str!("../../thaw-registry/src/registry/builtins/system/vm_context.js")
    );
    assert_eq!(one(&src), "a,b,c,function");
}

#[test]
fn hint_stats_bcrypt_shape() {
    // A 40-name wrapper (its name filter saturates) around a bcrypt-like kernel called 1000 times.
    let vars: String = (0..40).map(|i| format!("var w{i} = {i};")).collect();
    let src = format!(
        "function wrap() {{ {vars} function enc(lr, off, P, S) {{ var l = lr[off], r = lr[off + 1], i = 0, n = 0; for (i = 0; i < 16; i++) {{ n = S[l >>> 24]; n += S[0x100 | ((l >> 16) & 0xff)]; r ^= n ^ P[i]; n = r; l ^= n; }} lr[off] = l; lr[off + 1] = r; }} return enc; }}
        const enc = wrap(); const P = []; for (let k = 0; k < 18; k++) P.push(k * 7919); const S = []; for (let k = 0; k < 1024; k++) S.push((k * 2654435761) >>> 0);
        const lr = [1, 2]; for (let c = 0; c < 1000; c++) enc(lr, 0, P, S); console.log(lr.length);"
    );
    let mut it = Interp::new();
    it.hint_stats.on = true;
    let _ = it.run(&src);
    assert_eq!(it.out, vec!["2".to_string()]);
    let st = &it.hint_stats;
    eprintln!("{}", st.summary());
    assert!(st.hit.get() > 0, "no hinted read hit: {}", st.summary());
    it.hint_stats.on = false;
}

#[test]
fn ident_hint_compound_assignment_targets_are_annotated() {
    // `n += v`, `r ^= v`, `l ^= v` read their target through `eval_ident`; the target ident must
    // carry a hint id like any other identifier read, so nothing in this kernel is unannotated.
    let src = "function enc(P) { var l = 1, r = 2, n = 0, i = 0; for (i = 0; i < 16; i++) { n += P[i]; r ^= n; l ^= r; } return l ^ r ^ n; }
        const P = []; for (let k = 0; k < 16; k++) P.push(k * 7919); let t = 0; for (let c = 0; c < 200; c++) t = enc(P); console.log(t);";
    let mut it = Interp::new();
    it.hint_stats.on = true;
    let _ = it.run(src);
    assert_eq!(it.out.len(), 1);
    let st = &it.hint_stats;
    eprintln!("{}", st.summary());
    assert_eq!(
        st.unannotated.get(),
        0,
        "unannotated reads remain: {}",
        st.summary()
    );
    assert!(st.hit.get() > 0, "no hinted read hit: {}", st.summary());
    it.hint_stats.on = false;
}

#[test]
fn hint_stats_package_factories_annotated() {
    // A bcrypt-shaped kernel inside a registry bundle factory: package code must be annotated at load.
    const BUNDLE: &str = r#"module.exports = (function(require){ var __thaw_bundle_entry_key = "m";
var __thaw_bundle_factories = { "m": function(module, exports, require) {
  var P = [], S = [];
  for (var k = 0; k < 18; k++) P.push(k * 7919);
  for (var k = 0; k < 1024; k++) S.push((k * 2654435761) >>> 0);
  function enc(lr) { var l = lr[0], r = lr[1], i = 0, n = 0; for (i = 0; i < 16; i++) { n = S[l >>> 24]; n = n + S[0x100 | ((l >> 16) & 0xff)]; r = r ^ (n ^ P[i]); n = r; l = l ^ n; } lr[0] = l; lr[1] = r; }
  exports.run = function () { var lr = [1, 2]; for (var c = 0; c < 1000; c++) enc(lr); return lr[0]; };
} };
var __thaw_bundle_require_maps = { "m": {} };
})(globalThis.require);"#;
    use crate::host::Package;
    let mut p = Package::load(BUNDLE).expect("loads");
    p.interp.hint_stats.on = true;
    assert!(p.call("run", &[]).is_ok());
    let st = &p.interp.hint_stats;
    eprintln!("{}", st.summary());
    assert!(st.hit.get() > 0, "no hinted read hit: {}", st.summary());
    assert!(
        st.unannotated.get() * 10 < st.reads.get(),
        "package reads left unannotated: {}",
        st.summary()
    );
    p.interp.hint_stats.on = false;
}

#[test]
fn ident_hint_conditional_let_layout_drift() {
    // `eval('var pre')` runs on some calls only, so `let t` sits at a different index of the
    // frame's list on each call. The read of `t` must follow the layout it actually sees.
    let mut it = Interp::new();
    it.hint_stats.on = true;
    let _ = it.run_sloppy("function f(c) { if (c) eval('var pre = 1'); let t = c ? 'T' : 'F'; return t } const out = []; for (let i = 0; i < 6; i++) out.push(f(i % 2 === 0)); console.log(out.join())");
    assert_eq!(it.out, vec!["T,F,T,F,T,F".to_string()]);
    eprintln!("{}", it.hint_stats.summary());
    it.hint_stats.on = false;
}

#[test]
fn ident_hint_mask_collision_resolves_both_names() {
    // Two names with the same filter bit, one bound in the outer scope and one in `f`. The read
    // of the outer name walks through `f`'s scope, whose bit is set, so it must look in that scope
    // and still find the outer binding.
    let mut pair = None;
    'search: for i in 0..200 {
        for j in i + 1..200 {
            let (a, b) = (format!("q{i}"), format!("q{j}"));
            if name_bit(&a) == name_bit(&b) {
                pair = Some((a, b));
                break 'search;
            }
        }
    }
    let (a, b) = pair.expect("two names share a filter bit");
    let src = format!(
        "let {a} = 'outer'; function f() {{ let {b} = 'inner'; const out = []; for (let k = 0; k < 3; k++) out.push({a}, {b}); return out.join(','); }} console.log(f(), f());"
    );
    // AST only: a compiled `f` reads its slots directly and never walks the hinted scopes
    let mut it = Interp::with_compile_mode(crate::compile::CompileMode::Off);
    it.hint_stats.on = true;
    let _ = it.run(&src);
    assert_eq!(
        it.out,
        vec!["outer,inner,outer,inner,outer,inner outer,inner,outer,inner,outer,inner".to_string()]
    );
    // the colliding scope is checked for the name, not given up on: the outer read still hits its hint
    assert!(
        it.hint_stats.hit.get() > 0 && it.hint_stats.miss_mid_mask.get() == 0,
        "{}",
        it.hint_stats.summary()
    );
    eprintln!("{}", it.hint_stats.summary());
    it.hint_stats.on = false;
}

// ----- no `prototype` object for methods, accessors and async functions (R5a) -----

#[test]
fn no_prototype_for_methods_accessors_and_async_functions() {
    assert_eq!(
        one(
            "var o = { m() {}, get g() { return 1; }, set s(v) {}, async am() {} };\n\
             class C { k() {} static s() {} get x() { return 1; } }\n\
             async function af() {}\n\
             var ae = async function () {};\n\
             var ar = async () => 1;\n\
             console.log(o.m.hasOwnProperty('prototype'), 'prototype' in o.m, \
             Object.getOwnPropertyDescriptor(o, 'g').get.hasOwnProperty('prototype'), \
             Object.getOwnPropertyDescriptor(o, 's').set.hasOwnProperty('prototype'), \
             o.am.hasOwnProperty('prototype'), C.prototype.k.hasOwnProperty('prototype'), \
             C.s.hasOwnProperty('prototype'), af.hasOwnProperty('prototype'), \
             ae.hasOwnProperty('prototype'), ar.hasOwnProperty('prototype'), \
             Object.getOwnPropertyNames(af).indexOf('prototype'))"
        ),
        "false false false false false false false false false false -1"
    );
}

#[test]
fn no_prototype_keeps_prototype_for_plain_functions_classes_and_generators() {
    assert_eq!(
        one("function f() {}\n\
             class C {}\n\
             function* g() {}\n\
             var o = { *gm() {} };\n\
             console.log(f.hasOwnProperty('prototype'), f.prototype.constructor === f, \
             C.prototype.constructor === C, g.hasOwnProperty('prototype'), \
             o.gm.hasOwnProperty('prototype'), typeof g.prototype)"),
        "true true true true true object"
    );
}

#[test]
fn no_prototype_new_works_on_plain_functions_and_classes() {
    assert_eq!(
        one("function P(a) { this.a = a; }\n\
             class K { constructor(v) { this.v = v; } }\n\
             var p = new P(3), k = new K(4);\n\
             console.log(p.a, p instanceof P, k.v, k instanceof K, P.prototype.isPrototypeOf(p))"),
        "3 true 4 true true"
    );
}

#[test]
fn no_prototype_async_and_method_closures_free_their_scope() {
    let mut it = Interp::new();
    assert!(it
        .run("async function zzNoProtoAsync() {} var zzo = { async zzNoProtoMethod() {} };")
        .is_ok());
    let find = |it: &Interp, n: &str| {
        it.fn_cache
            .values()
            .find(|d| d.name.as_deref() == Some(n))
            .cloned()
            .expect("cached definition")
    };
    let defs = [find(&it, "zzNoProtoAsync"), find(&it, "zzNoProtoMethod")];
    let scope = Scope::new(Some(it.global.clone()));
    let weak = Rc::downgrade(&scope);
    for i in 0..10_000 {
        drop(it.closure_from_def(defs[i % 2].clone(), &scope));
    }
    drop(scope);
    assert!(
        weak.upgrade().is_none(),
        "10k async functions / methods kept their scope alive"
    );
}

// ----- lazy `prototype` for ordinary functions (R5b): every observable result is unchanged -----

#[test]
fn lazy_prototype_key_order_is_unchanged_by_materialisation() {
    assert_eq!(
        one("function f(){}; f.a=1; console.log(JSON.stringify(Object.getOwnPropertyNames(f)), JSON.stringify(Reflect.ownKeys(f)), JSON.stringify(Object.keys(f)));"),
        r#"["length","name","arguments","caller","prototype","a"] ["length","name","arguments","caller","prototype","a"] ["a"]"#
    );
    assert_eq!(
        one("function f(){}; f.a=1; f.prototype; console.log(JSON.stringify(Object.getOwnPropertyNames(f)), JSON.stringify(Reflect.ownKeys(f)), JSON.stringify(Object.keys(f)));"),
        r#"["length","name","arguments","caller","prototype","a"] ["length","name","arguments","caller","prototype","a"] ["a"]"#
    );
    assert_eq!(
        one("var g = function(){}; console.log(JSON.stringify(Object.getOwnPropertyNames(g)));"),
        r#"["length","name","arguments","caller","prototype"]"#
    );
    assert_eq!(
        one("var g = function(){}; g.prototype; g.x = 2; console.log(JSON.stringify(Object.getOwnPropertyNames(g)), JSON.stringify(Object.keys(g)));"),
        r#"["length","name","arguments","caller","prototype","x"] ["x"]"#
    );
    // more than INDEX_MIN properties: the hash index must still find the placeholder
    assert_eq!(
        one("function m(){}; for (var i=0;i<30;i++) m['k'+i]=i; console.log(JSON.stringify(Object.getOwnPropertyNames(m)).length, JSON.stringify(Object.getOwnPropertyNames(m).slice(0,4)), Object.getOwnPropertyNames(m).indexOf('prototype')); m.prototype; console.log(JSON.stringify(Object.getOwnPropertyNames(m).slice(0,4)), Object.getOwnPropertyNames(m).indexOf('prototype'), Object.getOwnPropertyNames(m).length);"),
        r#"220 ["length","name","arguments","caller"] 4|["length","name","arguments","caller"] 4 35"#
    );
    // a later non-enumerable key stays after the prototype, as before
    assert_eq!(
        one("function f(){}; f.a=1; Object.defineProperty(f,'z',{value:1,enumerable:true}); console.log(JSON.stringify(Object.getOwnPropertyNames(f)), JSON.stringify(Object.keys(f)));"),
        r#"["length","name","arguments","caller","prototype","a","z"] ["a","z"]"#
    );
    assert_eq!(
        one("function f(){}; f.z=3; console.log(Object.keys(Object.getOwnPropertyDescriptors(f)).join(','));"),
        "length,name,arguments,caller,prototype,z"
    );
    assert_eq!(
        one("function f(){}; console.log(Object.getOwnPropertyNames(f).join(','), Object.getOwnPropertyDescriptor(f,'name').value, Object.getOwnPropertyDescriptor(f,'length').value);"),
        "length,name,arguments,caller,prototype f 0"
    );
    assert_eq!(
        one("function f(){}; console.log(f.hasOwnProperty('prototype'), 'prototype' in f, Object.prototype.hasOwnProperty.call(f,'prototype'), Object.getOwnPropertyNames(f).indexOf('prototype'));"),
        "true true true 4"
    );
}

#[test]
fn lazy_prototype_descriptors_and_constructor_flags() {
    assert_eq!(
        one("function f(){}; var d = Object.getOwnPropertyDescriptor(f,'prototype'); console.log(d.writable, d.enumerable, d.configurable, typeof d.value, d.value.constructor === f);"),
        "true false false object true"
    );
    assert_eq!(
        one("function f(){}; f.prototype; var d = Object.getOwnPropertyDescriptor(f,'prototype'); console.log(d.writable, d.enumerable, d.configurable, typeof d.value, d.value.constructor === f);"),
        "true false false object true"
    );
    assert_eq!(
        one("function f(){}; var d = Object.getOwnPropertyDescriptor(f.prototype,'constructor'); console.log(d.writable, d.enumerable, d.configurable, d.value === f, Object.getOwnPropertyNames(f.prototype).join(','));"),
        "true false true true constructor"
    );
    assert_eq!(
        one("function f(){}; var all = Object.getOwnPropertyDescriptors(f); console.log(all.prototype.writable, all.prototype.enumerable, all.prototype.configurable, all.prototype.value.constructor === f);"),
        "true false false true"
    );
    assert_eq!(
        one("function f(){}; Object.defineProperty(f,'prototype',{value:{k:2}}); console.log(new f().k, JSON.stringify(Object.getOwnPropertyDescriptor(f,'prototype').writable));"),
        "2 true"
    );
    assert_eq!(
        one("function f(){}; console.log(Reflect.deleteProperty(f,'prototype'), f.hasOwnProperty('prototype'), f.propertyIsEnumerable('prototype'));"),
        "false true false"
    );
}

#[test]
fn lazy_prototype_new_instanceof_and_constructor_identity() {
    assert_eq!(
        one("function f(){ this.v = 1; }; console.log(f.prototype.constructor === f, new f().v, new f() instanceof f, new f().constructor === f, Object.getPrototypeOf(new f()) === f.prototype);"),
        "true 1 true true true"
    );
    assert_eq!(
        one("function f(){ this.v = 1; }; var o = new f(); console.log(o.v, o instanceof f, Object.getPrototypeOf(o) === f.prototype, f.prototype.constructor === f);"),
        "1 true true true"
    );
    assert_eq!(
        one("function f(){}; var p0 = f.prototype; f.prototype = {x:1}; console.log(new f().x, p0 === f.prototype, p0.constructor === f);"),
        "1 false true"
    );
    assert_eq!(
        one("function f(){}; f.prototype = {x:1}; console.log(new f().x, f.hasOwnProperty('prototype'));"),
        "1 true"
    );
    assert_eq!(
        one("function Base(){ this.b = 1; }; class D extends Base { constructor(){ super(); this.d = 2; } }; var x = new D(); console.log(x.b, x.d, Object.getPrototypeOf(D) === Base, x instanceof Base, x instanceof D);"),
        "1 2 true true true"
    );
    assert_eq!(
        one("function Base(){ this.b = 1; }; class D extends Base {}; console.log(new D().b, Object.getPrototypeOf(D.prototype) === Base.prototype);"),
        "1 true"
    );
    assert_eq!(
        one("function f(){ this.who = 'f'; }; function g(){}; g.prototype = {z: 9}; var r = Reflect.construct(f, [], g); console.log(r.who, Object.getPrototypeOf(r) === g.prototype, r.z);"),
        "f true 9"
    );
    assert_eq!(
        one("var p = new Proxy(function(){ this.q = 1 }, {}); var o = new p(); console.log(o.q, o instanceof p);"),
        "1 true"
    );
    assert_eq!(
        one("var P = new Proxy(function(){}, { construct(t, args, nt) { return { via: 'trap' }; } }); console.log(JSON.stringify(new P()));"),
        r#"{"via":"trap"}"#
    );
}

#[test]
fn lazy_prototype_integrity_and_seal_flags() {
    assert_eq!(
        one("function f(){}; console.log(Object.isFrozen(f), Object.isSealed(f), Object.isExtensible(f));"),
        "false false true"
    );
    assert_eq!(
        one("function f(){}; Object.freeze(f); var d = Object.getOwnPropertyDescriptor(f,'prototype'); console.log(Object.isFrozen(f), Object.isSealed(f), d.writable, d.configurable, d.enumerable, d.value.constructor === f);"),
        "true true false false false true"
    );
    assert_eq!(
        one("function f(){}; f.prototype; Object.freeze(f); var d = Object.getOwnPropertyDescriptor(f,'prototype'); console.log(Object.isFrozen(f), d.writable, d.configurable, d.value.constructor === f);"),
        "true false false true"
    );
    assert_eq!(
        one("function f(){}; Object.seal(f); var d = Object.getOwnPropertyDescriptor(f,'prototype'); console.log(Object.isSealed(f), Object.isFrozen(f), d.writable, d.configurable, d.enumerable);"),
        "true false true false false"
    );
    assert_eq!(
        one("function f(){}; Object.preventExtensions(f); console.log(Object.isExtensible(f), Object.isFrozen(f), Object.isSealed(f), JSON.stringify(Object.getOwnPropertyNames(f)));"),
        r#"false false true ["length","name","arguments","caller","prototype"]"#
    );
    assert_eq!(
        one("function f(){}; Object.freeze(f); f.prototype.q = 1; console.log(f.prototype.q, Object.isFrozen(f.prototype));"),
        "1 false"
    );
}

#[test]
fn lazy_prototype_json_assign_spread_and_inspect_skip_it() {
    assert_eq!(
        one("function f(){}; f.a = 1; console.log(JSON.stringify({fn: f, n: 1}), JSON.stringify(Object.assign({}, f)), JSON.stringify({...f}), JSON.stringify(Object.entries(f)));"),
        r#"{"n":1} {"a":1} {"a":1} [["a",1]]"#
    );
    assert_eq!(
        one("function f(){}; f.prototype; f.a = 1; console.log(JSON.stringify({fn: f, n: 1}), JSON.stringify(Object.assign({}, f)), JSON.stringify({...f}), JSON.stringify(Object.entries(f)));"),
        r#"{"n":1} {"a":1} {"a":1} [["a",1]]"#
    );
    assert_eq!(
        one("function f(){}; console.log(f); console.log(f.prototype.constructor === f, f);"),
        "[Function: f]|true [Function: f]"
    );
    assert_eq!(
        one("function f(){}; f.e = 1; var ks = []; for (var k in f) ks.push(k); console.log(JSON.stringify(ks));"),
        r#"["e"]"#
    );
}

#[test]
fn lazy_prototype_generators_arrows_methods_and_bound_functions() {
    assert_eq!(
        one("function* gen(){}; var d = Object.getOwnPropertyDescriptor(gen,'prototype'); console.log(JSON.stringify(Object.getOwnPropertyNames(gen)), d.writable, d.enumerable, d.configurable, Object.getPrototypeOf(gen.prototype) === Object.getPrototypeOf(function*(){}).prototype, typeof gen.prototype);"),
        r#"["length","name","prototype"] true false false true object"#
    );
    assert_eq!(
        one("function* gen(){ yield 1; yield 2; }; console.log([...gen()].join(','), Object.getPrototypeOf(gen()) === gen.prototype);"),
        "1,2 true"
    );
    assert_eq!(
        one("var o = { m() {} }; var ar = () => 1; async function af(){}; console.log(o.m.hasOwnProperty('prototype'), ar.hasOwnProperty('prototype'), af.hasOwnProperty('prototype'), JSON.stringify(Object.getOwnPropertyNames(ar)), JSON.stringify(Object.getOwnPropertyNames(o.m)));"),
        r#"false false false ["length","name"] ["length","name"]"#
    );
    assert_eq!(
        one("function f(a){ this.k = a; }; var b = f.bind(null, 5); console.log(b.hasOwnProperty('prototype'), JSON.stringify(Object.getOwnPropertyNames(b)), new b().k, new b() instanceof f);"),
        r#"false ["length","name"] 5 true"#
    );
    assert_eq!(
        one("function f(a,b){}; console.log(f.call(null), f.apply(null, []), f.name, f.length, JSON.stringify(Object.getOwnPropertyNames(f)));"),
        r#"undefined undefined f 2 ["length","name","arguments","caller","prototype"]"#
    );
    assert_eq!(
        one("function F(){}; F.prototype.m = function(){}; var inst = new F(); console.log(inst.m === F.prototype.m, JSON.stringify(Object.getOwnPropertyNames(F.prototype)), Object.getOwnPropertyDescriptor(F,'prototype').writable);"),
        r#"true ["constructor","m"] true"#
    );
    assert_eq!(
        one("function mk(){ return function(){}; }; var a = mk(), b = mk(); console.log(a.prototype !== b.prototype, a.prototype.constructor === a, b.prototype.constructor === b);"),
        "true true true"
    );
}

#[test]
fn lazy_prototype_plain_closures_free_their_scope() {
    let mut it = Interp::new();
    assert!(it.run("function zzLazyPlain() {}").is_ok());
    let def = it
        .fn_cache
        .values()
        .find(|d| d.name.as_deref() == Some("zzLazyPlain"))
        .cloned()
        .expect("cached definition");
    let scope = Scope::new(Some(it.global.clone()));
    let weak = Rc::downgrade(&scope);
    for _ in 0..10_000 {
        drop(it.closure_from_def(def.clone(), &scope));
    }
    drop(scope);
    assert!(
        weak.upgrade().is_none(),
        "10k plain functions that never touched `prototype` kept their scope alive"
    );
}

#[test]
fn lazy_prototype_name_length_call_and_bind_do_not_materialise_it() {
    let mut it = Interp::new();
    assert!(it.run("function zzLazyRead(a, b) {}").is_ok());
    let def = it
        .fn_cache
        .values()
        .find(|d| d.name.as_deref() == Some("zzLazyRead"))
        .cloned()
        .expect("cached definition");
    let scope = Scope::new(Some(it.global.clone()));
    let weak = Rc::downgrade(&scope);
    for _ in 0..10_000 {
        let f = it.closure_from_def(def.clone(), &scope);
        assert!(it.get(&f, "name").is_ok());
        assert!(it.get(&f, "length").is_ok());
        assert!(it.get(&f, "call").is_ok());
        assert!(it.get(&f, "bind").is_ok());
    }
    drop(scope);
    assert!(
        weak.upgrade().is_none(),
        "reading name/length/call/bind materialised `prototype` and kept the scope alive"
    );
}

// ----- `Response | Promise<Response>`-style returns: flag bit 2 awaits only a returned Promise -----

const UNION_RETURN_BUNDLE: &str = r#"module.exports = (function(require){
var __thaw_bundle_factories = {
"u/index.js": function(module, exports, require) {
  class Hub {
    later(v) { return Promise.resolve(v * 3); }
    twice(n) { return n * 2; }
    boom() { return Promise.reject(new TypeError('nope')); }
  }
  exports.Hub = Hub;
},
};
var __thaw_bundle_require_maps = { "u/index.js": {}, };
var __thaw_bundle_entry_key = "u/index.js";
})(globalThis.require);"#;

fn class_call_with_flags(
    symbol: &str,
    args: &str,
    receiver: i64,
    flags: u8,
) -> Result<String, String> {
    use std::ffi::{CStr, CString};
    let (symbol, args) = (CString::new(symbol).unwrap(), CString::new(args).unwrap());
    let result = crate::host::thaw_tjs_class_call(symbol.as_ptr(), args.as_ptr(), receiver, flags);
    // SAFETY: both strings come from `thaw_tjs_class_call` and are freed exactly once.
    unsafe {
        if result.value.is_null() {
            let error = CStr::from_ptr(result.error).to_str().unwrap().to_string();
            crate::host::thaw_tjs_free(result.error);
            Err(error)
        } else {
            let value = CStr::from_ptr(result.value).to_str().unwrap().to_string();
            crate::host::thaw_tjs_free(result.value);
            Ok(value)
        }
    }
}

#[test]
fn class_call_bit_two_settles_a_promise_result_only() {
    use std::ffi::CString;
    let (name, source) = (
        CString::new("u").unwrap(),
        CString::new(UNION_RETURN_BUNDLE).unwrap(),
    );
    assert_eq!(
        crate::host::thaw_tjs_register(name.as_ptr(), source.as_ptr()),
        1
    );
    let hub: i64 = class_call_with_flags("$new$u::Hub$arity0", "[]", 0, 1)
        .unwrap()
        .parse()
        .unwrap();
    // bit 2 alone settles a returned Promise to its value
    assert_eq!(
        class_call_with_flags("$method$u::Hub$later$overload0$arity1", "[5]", hub, 4).unwrap(),
        "15"
    );
    // a non-Promise result is passed through unchanged
    assert_eq!(
        class_call_with_flags("$method$u::Hub$twice$overload0$arity1", "[4]", hub, 4).unwrap(),
        "8"
    );
    // a rejected Promise under bit 2 is an error, like bit 1
    assert_eq!(
        class_call_with_flags("$method$u::Hub$boom$overload0$arity0", "[]", hub, 4).unwrap_err(),
        "TypeError: nope"
    );
    // bit 1 keeps its meaning
    assert_eq!(
        class_call_with_flags("$method$u::Hub$later$overload0$arity1", "[2]", hub, 2).unwrap(),
        "6"
    );
}

const SETTER_BUNDLE: &str = r#"module.exports = (function(require){
var __thaw_bundle_factories = {
"s/index.js": function(module, exports, require) {
  class Cell {
    constructor() { this.v = 'a'; }
    get() { return this.v; }
    freeze() { Object.freeze(this); return this; }
  }
  exports.Cell = Cell;
},
};
var __thaw_bundle_require_maps = { "s/index.js": {}, };
var __thaw_bundle_entry_key = "s/index.js";
})(globalThis.require);"#;

#[test]
fn class_setter_op_assigns_through_strict_set_and_throws_on_a_frozen_receiver() {
    use std::ffi::CString;
    let (name, source) = (
        CString::new("s").unwrap(),
        CString::new(SETTER_BUNDLE).unwrap(),
    );
    assert_eq!(
        crate::host::thaw_tjs_register(name.as_ptr(), source.as_ptr()),
        1
    );
    let cell: i64 = class_call_with_flags("$new$s::Cell$arity0", "[]", 0, 1)
        .unwrap()
        .parse()
        .unwrap();
    // the setter returns the assigned value; the write is visible to a method reading it back
    assert_eq!(
        class_call_with_flags("$setter$s::Cell$v$overload0$arity1", "[\"b\"]", cell, 0).unwrap(),
        "\"b\""
    );
    assert_eq!(
        class_call_with_flags("$method$s::Cell$get$overload0$arity0", "[]", cell, 0).unwrap(),
        "\"b\""
    );
    // strict: a write to a frozen receiver throws (Interp::set alone would ignore it)
    class_call_with_flags("$method$s::Cell$freeze$overload0$arity0", "[]", cell, 0).unwrap();
    let error = class_call_with_flags("$setter$s::Cell$v$overload0$arity1", "[\"c\"]", cell, 0)
        .unwrap_err();
    assert!(
        error.contains("Cannot assign to read only property 'v'"),
        "{error}"
    );
    assert_eq!(
        class_call_with_flags("$method$s::Cell$get$overload0$arity0", "[]", cell, 0).unwrap(),
        "\"b\""
    );
}

/// The `"$kind$` markers a generator source emits (`"$getter$`, `"$staticmethod$`, ...); a `$name$` in a doc
/// comment is not preceded by a quote and is skipped.
fn generated_class_op_kinds(source: &str) -> std::collections::BTreeSet<String> {
    let mut kinds = std::collections::BTreeSet::new();
    for (index, _) in source.match_indices("\"$") {
        let rest = &source[index + 2..];
        let kind: String = rest
            .chars()
            .take_while(|c| c.is_ascii_lowercase())
            .collect();
        if !kind.is_empty() && rest[kind.len()..].starts_with('$') {
            kinds.insert(kind);
        }
    }
    kinds
}

#[test]
fn every_generated_class_op_kind_is_handled_by_thaw_js() {
    // The kinds are read from the generator sources, not listed by hand: a kind emitted by shim_support.rs,
    // shim_generation.rs or thaw-hir lower.rs that class_call does not handle fails here (its "unsupported
    // class operation" error is the one the thaw-llvm build refusal used to stand for).
    let generated: std::collections::BTreeSet<String> = [
        include_str!("../../thaw-cli/src/registry_integration/shim_support.rs"),
        include_str!("../../thaw-cli/src/registry_integration/shim_generation.rs"),
        include_str!("../../thaw-hir/src/lower.rs"),
    ]
    .into_iter()
    .flat_map(generated_class_op_kinds)
    .collect();
    assert!(
        [
            "new",
            "method",
            "getter",
            "setter",
            "staticgetter",
            "staticsetter"
        ]
        .iter()
        .all(|kind| generated.contains(*kind)),
        "scanner found {generated:?}"
    );
    for kind in &generated {
        let symbol = format!("${kind}$s::Cell$v$overload0$arity0");
        if let Err(error) = class_call_with_flags(&symbol, "[]", 0, 0) {
            assert!(
                !error.contains("unsupported class operation"),
                "{symbol} (generated kind `{kind}`): {error}"
            );
        }
    }
}

const GETTER_BUNDLE: &str = r#"module.exports = (function(require){
var __thaw_bundle_factories = {
"g/index.js": function(module, exports, require) {
  class Box {
    constructor() { this.n = 4; }
    get doubled() { return this.n * 2; }
  }
  class Cfg {
    static freeze() { Object.freeze(this); }
    static get w() { return 'w:' + Cfg.v; }
  }
  Cfg.v = 'a';
  exports.Box = Box;
  exports.Cfg = Cfg;
},
};
var __thaw_bundle_require_maps = { "g/index.js": {}, };
var __thaw_bundle_entry_key = "g/index.js";
})(globalThis.require);"#;

#[test]
fn class_getter_op_reads_the_property_through_the_receiver_handle() {
    use std::ffi::CString;
    let (name, source) = (
        CString::new("gi").unwrap(),
        CString::new(GETTER_BUNDLE).unwrap(),
    );
    assert_eq!(
        crate::host::thaw_tjs_register(name.as_ptr(), source.as_ptr()),
        1
    );
    let box_handle: i64 = class_call_with_flags("$new$gi::Box$arity0", "[]", 0, 1)
        .unwrap()
        .parse()
        .unwrap();
    assert_eq!(
        class_call_with_flags("$getter$gi::Box$doubled", "[]", box_handle, 0).unwrap(),
        "8"
    );
    assert_eq!(
        class_call_with_flags("$getter$gi::Box$n", "[]", box_handle, 0).unwrap(),
        "4"
    );
}

#[test]
fn static_getter_op_reads_from_the_class_constructor() {
    use std::ffi::CString;
    let (name, source) = (
        CString::new("sg").unwrap(),
        CString::new(GETTER_BUNDLE).unwrap(),
    );
    assert_eq!(
        crate::host::thaw_tjs_register(name.as_ptr(), source.as_ptr()),
        1
    );
    assert_eq!(
        class_call_with_flags("$staticgetter$sg::Cfg$v", "[]", 0, 0).unwrap(),
        "\"a\""
    );
    assert_eq!(
        class_call_with_flags("$staticgetter$sg::Cfg$w", "[]", 0, 0).unwrap(),
        "\"w:a\""
    );
}

#[test]
fn static_setter_op_assigns_on_the_constructor_and_throws_on_a_frozen_one() {
    use std::ffi::CString;
    let (name, source) = (
        CString::new("ss").unwrap(),
        CString::new(GETTER_BUNDLE).unwrap(),
    );
    assert_eq!(
        crate::host::thaw_tjs_register(name.as_ptr(), source.as_ptr()),
        1
    );
    // the setter returns the assigned value; the write is visible to the static getter
    assert_eq!(
        class_call_with_flags("$staticsetter$ss::Cfg$v", "[\"b\"]", 0, 0).unwrap(),
        "\"b\""
    );
    assert_eq!(
        class_call_with_flags("$staticgetter$ss::Cfg$v", "[]", 0, 0).unwrap(),
        "\"b\""
    );
    // strict: a write to a frozen constructor throws (Interp::set alone would ignore it)
    class_call_with_flags("$staticmethod$ss::Cfg$freeze$overload0$arity0", "[]", 0, 0).unwrap();
    let error = class_call_with_flags("$staticsetter$ss::Cfg$v", "[\"c\"]", 0, 0).unwrap_err();
    assert!(
        error.contains("Cannot assign to read only property 'v'"),
        "{error}"
    );
    assert_eq!(
        class_call_with_flags("$staticgetter$ss::Cfg$v", "[]", 0, 0).unwrap(),
        "\"b\""
    );
}

// Node 22 prints: tick1, uncaught:boom, tick2, tick3, done (exit 0).
#[test]
fn set_interval_keeps_ticking_after_a_throwing_tick_under_uncaught_exception() {
    let (out, code) = main_run(
        "process.on('uncaughtException', function (e) { console.log('uncaught:' + e.message); });
         var n = 0; var t = setInterval(function () {
           n++; console.log('tick' + n);
           if (n === 1) throw new Error('boom');
           if (n === 3) { clearInterval(t); console.log('done'); }
         }, 1);",
    );
    assert_eq!(out.join("|"), "tick1|uncaught:boom|tick2|tick3|done");
    assert_eq!(code, 0);
}

/// TJ171: async bodies run on coroutine threads with their own counters; a timer id handed out there must not
/// equal a host-thread timer's id, or `clearTimeout` on the async side deletes the host's interval.
/// Count-based (not a sentinel delay) so a slow first loop pass cannot fake the result.
/// Node prints `ok` for the same script (scratch: thaw-tmp/tmp-run/tj171/timer_collide.js).
#[test]
fn async_body_timers_do_not_collide_with_host_thread_timer_ids() {
    let mut it = Interp::new();
    it.run_main(
        "let ticks = 0; \
         const iv = setInterval(() => { if (++ticks === 3) { console.log('ok'); clearInterval(iv); clearTimeout(fb); } }, 2); \
         async function other() { await null; const t = setTimeout(() => {}, 1000); clearTimeout(t); } \
         other(); \
         const fb = setTimeout(() => { console.log('stalled:' + ticks); clearInterval(iv); }, 3000);",
    )
    .expect("runs");
    assert_eq!(it.out.join("|"), "ok");
}

// ----- the terminal loop drives the compiled native http server (`thaw_http_poll_servers`) -----

/// Serialises the tests that install `TEST_SERVER_POLL` (process-wide).
static SERVER_POLL_TEST: std::sync::Mutex<()> = std::sync::Mutex::new(());
static SERVER_POLLS: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);

/// Live (bit 0) for the first calls, then idle; the first call also reports a ran callback (bit 1).
extern "C" fn fake_server_poll() -> u8 {
    match SERVER_POLLS.fetch_add(1, std::sync::atomic::Ordering::SeqCst) {
        0 => 3,
        1..=4 => 1,
        _ => 0,
    }
}

/// Runs `body` on a fresh thread (host tables are thread-local) and fails instead of hanging.
fn guarded(body: impl FnOnce() + Send + 'static) {
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        crate::host::TEST_HOOKS_APPLY.with(|apply| apply.set(true));
        body();
        let _ = tx.send(());
    });
    rx.recv_timeout(slow_test_deadline(20))
        .expect("event loop did not finish in time");
}

#[test]
fn terminal_loop_polls_native_servers_until_idle() {
    use crate::host::{thaw_tjs_run_event_loop, TEST_SERVER_POLL};
    let _guard = SERVER_POLL_TEST.lock().unwrap_or_else(|e| e.into_inner());
    *TEST_SERVER_POLL.lock().unwrap() = Some(fake_server_poll);
    SERVER_POLLS.store(0, std::sync::atomic::Ordering::SeqCst);
    guarded(|| {
        thaw_tjs_run_event_loop();
    });
    *TEST_SERVER_POLL.lock().unwrap() = None;
    // before the fix the loop has no packages and breaks at once: 0 polls
    assert!(SERVER_POLLS.load(std::sync::atomic::Ordering::SeqCst) >= 6);
}

#[test]
fn package_timer_wait_is_capped_while_a_native_server_is_live() {
    use crate::host::{thaw_tjs_register, thaw_tjs_run_event_loop, TEST_SERVER_POLL};
    let _guard = SERVER_POLL_TEST.lock().unwrap_or_else(|e| e.into_inner());
    *TEST_SERVER_POLL.lock().unwrap() = Some(fake_server_poll_40);
    SERVER_POLLS.store(0, std::sync::atomic::Ordering::SeqCst);
    guarded(|| {
        let (name, source) = (
            std::ffi::CString::new("tmr").unwrap(),
            std::ffi::CString::new(
                r#"module.exports = (function(require){
var __thaw_bundle_factories = { "tmr/index.js": function(module, exports, require) {
  exports.t = function () { setTimeout(function () {}, 150); };
}, };
var __thaw_bundle_require_maps = { "tmr/index.js": {}, };
var __thaw_bundle_entry_key = "tmr/index.js";
})(globalThis.require);"#,
            )
            .unwrap(),
        );
        assert_eq!(thaw_tjs_register(name.as_ptr(), source.as_ptr()), 1);
        typed_call("tmr::t", "[]").expect("arm timer");
        thaw_tjs_run_event_loop();
    });
    *TEST_SERVER_POLL.lock().unwrap() = None;
    // a 2 ms cap over the 150 ms timer gives ~40 polls while the server is live; a single sleep gives ~0
    assert!(SERVER_POLLS.load(std::sync::atomic::Ordering::SeqCst) >= 20);
}

/// Live for 40 calls, then idle (the 150 ms timer test).
extern "C" fn fake_server_poll_40() -> u8 {
    let n = SERVER_POLLS.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
    u8::from(n < 40)
}

/// Live for every call: a listening server that never goes idle.
extern "C" fn fake_server_poll_forever() -> u8 {
    SERVER_POLLS.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
    1
}

/// Reports a latched unhandled rejection once the loop has polled three times.
extern "C" fn fake_unhandled_after_three_polls() -> u8 {
    u8::from(SERVER_POLLS.load(std::sync::atomic::Ordering::SeqCst) >= 3)
}

/// Exit status of the loop run by `guarded` (set inside the spawned thread).
static LOOP_STATUS: std::sync::atomic::AtomicI32 = std::sync::atomic::AtomicI32::new(i32::MIN);

#[test]
fn terminal_loop_exits_when_native_unhandled_failure_latched_while_server_live() {
    use crate::host::{thaw_tjs_run_event_loop, TEST_SERVER_POLL, TEST_UNHANDLED_FAILURE};
    let _guard = SERVER_POLL_TEST.lock().unwrap_or_else(|e| e.into_inner());
    *TEST_SERVER_POLL.lock().unwrap() = Some(fake_server_poll_forever);
    *TEST_UNHANDLED_FAILURE.lock().unwrap() = Some(fake_unhandled_after_three_polls);
    SERVER_POLLS.store(0, std::sync::atomic::Ordering::SeqCst);
    guarded(|| {
        LOOP_STATUS.store(
            thaw_tjs_run_event_loop(),
            std::sync::atomic::Ordering::SeqCst,
        );
    });
    *TEST_UNHANDLED_FAILURE.lock().unwrap() = None;
    *TEST_SERVER_POLL.lock().unwrap() = None;
    assert_eq!(LOOP_STATUS.load(std::sync::atomic::Ordering::SeqCst), 1);
    // the loop stops on the first check after the failure latches, not after a server-driven spin
    assert!(SERVER_POLLS.load(std::sync::atomic::Ordering::SeqCst) <= 4);
}

/// Reports a latched unhandled rejection from the first poll on.
extern "C" fn fake_unhandled_at_once() -> u8 {
    1
}

/// An unhandled native rejection ends the loop at the next drain, before a later timer of the realm runs.
#[test]
fn terminal_loop_stops_before_a_timer_when_a_native_rejection_is_latched() {
    use crate::host::{thaw_tjs_run_event_loop, TEST_UNHANDLED_FAILURE};
    let _guard = SERVER_POLL_TEST.lock().unwrap_or_else(|e| e.into_inner());
    *TEST_UNHANDLED_FAILURE.lock().unwrap() = Some(fake_unhandled_at_once);
    // the realm lives on the thread that loads it
    guarded(|| {
        let source = std::ffi::CString::new(
            "globalThis.__late = 0; setTimeout(() => { globalThis.__late = 1; }, 150);",
        )
        .unwrap();
        assert_eq!(crate::host::thaw_tjs_load_script(source.as_ptr()), 1);
        LOOP_STATUS.store(
            thaw_tjs_run_event_loop(),
            std::sync::atomic::Ordering::SeqCst,
        );
        let name = std::ffi::CString::new("__late").unwrap();
        let handle = crate::host::thaw_tjs_get_global(name.as_ptr());
        assert!(handle > 0);
        let result = crate::host::thaw_tjs_host_query_result(handle as u64, 2);
        assert!(result.error.is_null());
        let text = unsafe { std::ffi::CStr::from_ptr(result.value) }
            .to_string_lossy()
            .into_owned();
        assert_eq!(text, "0", "the timer ran after the failure latched");
    });
    *TEST_UNHANDLED_FAILURE.lock().unwrap() = None;
    assert_eq!(LOOP_STATUS.load(std::sync::atomic::Ordering::SeqCst), 1);
}

#[test]
fn terminal_loop_exits_when_a_realm_throws_while_server_live() {
    use crate::host::{thaw_tjs_register, thaw_tjs_run_event_loop, TEST_SERVER_POLL};
    let _guard = SERVER_POLL_TEST.lock().unwrap_or_else(|e| e.into_inner());
    *TEST_SERVER_POLL.lock().unwrap() = Some(fake_server_poll_forever);
    SERVER_POLLS.store(0, std::sync::atomic::Ordering::SeqCst);
    guarded(|| {
        let (name, source) = (
            std::ffi::CString::new("thr").unwrap(),
            std::ffi::CString::new(
                r#"module.exports = (function(require){
var __thaw_bundle_factories = { "thr/index.js": function(module, exports, require) {
  exports.t = function () { setTimeout(function () { throw new Error("t"); }, 5); };
}, };
var __thaw_bundle_require_maps = { "thr/index.js": {}, };
var __thaw_bundle_entry_key = "thr/index.js";
})(globalThis.require);"#,
            )
            .unwrap(),
        );
        assert_eq!(thaw_tjs_register(name.as_ptr(), source.as_ptr()), 1);
        typed_call("thr::t", "[]").expect("arm timer");
        LOOP_STATUS.store(
            thaw_tjs_run_event_loop(),
            std::sync::atomic::Ordering::SeqCst,
        );
    });
    *TEST_SERVER_POLL.lock().unwrap() = None;
    assert_eq!(LOOP_STATUS.load(std::sync::atomic::Ordering::SeqCst), 1);
}

#[test]
fn fetch_await_services_a_live_native_server_in_the_same_process() {
    use crate::host::TEST_SERVER_POLL;
    let _guard = SERVER_POLL_TEST.lock().unwrap_or_else(|e| e.into_inner());
    *TEST_SERVER_POLL.lock().unwrap() = Some(fake_server_poll_40);
    SERVER_POLLS.store(0, std::sync::atomic::Ordering::SeqCst);
    guarded(|| {
        let mut it = Interp::new();
        // nothing else in this realm can settle it: the awaited answer comes from the server in this process
        let Ok(v) = it.run("new Promise(function () {})") else {
            panic!("promise")
        };
        let Ok(settled) = it.await_settled(&v) else {
            panic!("loop runs")
        };
        assert!(settled.is_none());
    });
    *TEST_SERVER_POLL.lock().unwrap() = None;
    // before the fix the await returns at once (no poll); now it polls until the server goes idle
    assert!(SERVER_POLLS.load(std::sync::atomic::Ordering::SeqCst) >= 40);
}

#[test]
fn q9_process_config_and_error_prepare_stack_trace_exist() {
    let (out, code) = main_run(
        "console.log(typeof process.config, typeof process.config.variables, typeof process.config.target_defaults);\n\
         console.log(Error.prepareStackTrace === undefined);\n\
         Error.prepareStackTrace = function (e, frames) { return 'x'; };\n\
         console.log(typeof Error.prepareStackTrace);",
    );
    assert_eq!(code, 0);
    assert_eq!(out.join("|"), "object object object|false|function");
}

#[test]
fn q9_scan_clean_for_process_config_and_prepare_stack_trace() {
    let src = "module.exports = (function(require){ var __thaw_bundle_factories = { \"p/index.js\": function(module, exports, require) { exports.c = process.config.variables; exports.p = Error.prepareStackTrace; } }; var __thaw_bundle_require_maps = { \"p/index.js\": {} }; var __thaw_bundle_entry_key = \"p/index.js\"; })(globalThis.require);";
    let report = crate::scan::scan_bundle(src).ok().unwrap();
    assert!(report.is_clean(), "{:?}", report.blockers);
}

#[test]
fn q9_addon_mode_tolerates_method_exports_only() {
    let src = "module.exports = (function(require){ var __thaw_bundle_factories = { \"p/index.js\": function(module, exports, require) { var b = require('./build/Release/x.node'); exports.v = b.encrypt_sync('a'); } }; var __thaw_bundle_require_maps = { \"p/index.js\": {} }; var __thaw_bundle_entry_key = \"p/index.js\"; })(globalThis.require);";
    let plain = crate::scan::scan_bundle(src).ok().unwrap();
    // plain mode still refuses the native addon through its `.node` require; `encrypt_sync` is not a Node method
    // name, so the method call itself is no blocker any more (R2: only Node names thaw lacks are flagged)
    assert!(
        plain
            .blockers
            .contains_key("require:./build/Release/x.node"),
        "{:?}",
        plain.blockers
    );
    assert!(
        !plain.blockers.contains_key("method:encrypt_sync"),
        "{:?}",
        plain.blockers
    );
    let addon = crate::scan::scan_addon_bundle(src).ok().unwrap();
    assert!(addon.is_clean(), "{:?}", addon.blockers);
    let with_eval = src.replace(
        "exports.v = b.encrypt_sync('a');",
        "exports.v = b.encrypt_sync('a'); eval('1');",
    );
    let report = crate::scan::scan_addon_bundle(&with_eval).ok().unwrap();
    // addon mode: a direct eval beside the method export is no scan blocker any more
    assert!(report.is_clean(), "{:?}", report.blockers);
}

#[test]
fn scan_addon_mode_tolerates_process_dlopen() {
    // process.dlopen of the package's own engine library is served by the napi bridge: addon mode tolerates it
    let bundle = r#"module.exports = (function(require){
var __thaw_bundle_factories = {
"addon/index.js": function(module, exports, require) {
  exports.load = function (h, m, p) { return process.dlopen(m, p) || h.dlopen(m, p); };
},
};
var __thaw_bundle_require_maps = { "addon/index.js": {}, };
var __thaw_bundle_entry_key = "addon/index.js";
})(globalThis.require);"#;
    let addon = crate::scan::scan_addon_bundle(bundle).ok().unwrap();
    assert!(addon.is_clean(), "{:?}", addon.blockers);
    let plain = crate::scan::scan_bundle(bundle).ok().unwrap();
    assert!(
        plain.blockers.contains_key("method:dlopen"),
        "{:?}",
        plain.blockers
    );
}

#[test]
fn scan_refuses_process_dlopen_even_when_the_bundle_defines_a_dlopen_key() {
    // Prisma-shaped: an os-constants object defines a `dlopen` key, which must not excuse a real process.dlopen call
    // (a runtime native addon load is never served on thaw-js, whoever defines a key of that name)
    for code in [
        "var c = { dlopen: { RTLD_LAZY: 1 } }; exports.a = function (m, p) { process.dlopen(m, p); };",
        "var c = { dlopen: { RTLD_LAZY: 1 } }; exports.a = function (m, p) { return require('os').constants.dlopen; }; exports.b = function (m, p) { process.dlopen(m, p); };",
        // a probe of the member is true on thaw-js (it exists and throws): it must not excuse the call either
        "exports.a = function (m, p) { if (typeof process.dlopen === 'function') { process.dlopen(m, p); } };",
        "exports.a = function (m, p) { return process.dlopen && process.dlopen(m, p); };",
    ] {
        let bundle = one_module_bundle(code, "");
        let report = crate::scan::scan_bundle(&bundle).ok().unwrap();
        assert!(
            report.blockers.contains_key("method:dlopen"),
            "{code}: {:?}",
            report.blockers
        );
        // addon mode serves the call through the napi bridge
        let addon = crate::scan::scan_addon_bundle(&bundle).ok().unwrap();
        assert!(!addon.blockers.contains_key("method:dlopen"), "{code}: {:?}", addon.blockers);
    }
}

/// W2 guard: reads of outer names through a 100-variable scope, and a shadowed name one hop deeper, give the
/// binding a by-name lookup gives (hinted reads included). Holds with or without the exact-membership check.
#[test]
fn hinted_reads_through_large_scopes_keep_the_visible_binding() {
    let decls: String = (0..100).map(|i| format!("let m{i} = {i};")).collect();
    let src = format!(
        "{decls} function f() {{ let m7 = 'inner'; return (() => m7 + m8)(); }} \
         function g() {{ return m50 + m99; }} console.log(f(), g(), f());"
    );
    let mut it = Interp::new();
    it.hint_stats.on = true;
    assert!(it.run(&src).is_ok());
    assert_eq!(it.out, vec!["inner8 149 inner8".to_string()]);
    let mut on = Interp::with_compile_mode(crate::compile::CompileMode::On);
    assert!(on.run(&src).is_ok());
    assert_eq!(on.out, it.out);
}

/// Hint ids are indices into one realm's table, but a closure annotated by realm `a` can run under realm
/// `b`, where the same id names another identifier's slot. The hit must not bind `b`'s recorded name.
#[test]
fn foreign_hint_slot_never_binds_another_identifiers_name() {
    for mode in [
        crate::compile::CompileMode::Off,
        crate::compile::CompileMode::On,
    ] {
        let mut a = Interp::with_compile_mode(mode);
        // `zzq` is the first identifier of `a`'s parse, so it owns hint slot 1 there.
        let inner = a
            .run("(function () { let String = 1; let zzq = 'text'; return function () { return typeof zzq; }; })()")
            .unwrap();
        let mut b = Interp::with_compile_mode(mode);
        // `String` is the first identifier of `b`'s parse: slot 1 records it at hops 1, index 0.
        assert!(b
            .run("(function () { let String = 1; return (function () { return String; })(); })()")
            .is_ok());
        for _ in 0..3 {
            let got = b.call(&inner, &Value::Undefined, &[]).unwrap();
            assert_eq!(b.to_str(&got).to_string(), "string");
        }
    }
}

#[test]
fn release_all_handles_drops_every_live_handle_and_reports_the_count() {
    let first = crate::host::store_handle(0, Value::Number(1.0));
    let second = crate::host::store_handle(0, Value::Number(2.0));
    assert_eq!(crate::host::thaw_tjs_retain_handle(second), 1);
    assert_eq!(crate::host::thaw_tjs_release_all_handles(), 2);
    assert!(!crate::host::handle_is_live(first));
    assert!(!crate::host::handle_is_live(second));
    assert_eq!(crate::host::thaw_tjs_release_all_handles(), 0);
}

/// A slot whose 20-bit generation is exhausted is retired, not wrapped: after more than 2^20 reuses of one
/// slot, the very first (long dead) id of that slot must not come back to life under a new occupant.
#[test]
fn handle_slot_generation_exhaustion_retires_the_slot() {
    use crate::host::{
        handle_is_live, store_handle, thaw_tjs_release_handle, thaw_tjs_retain_handle,
    };
    let first = store_handle(0, Value::Number(0.0));
    thaw_tjs_release_handle(first);
    let before = crate::host::HANDLES.with(|h| h.borrow().len());
    let mut live = 0;
    for i in 0..1_200_000u32 {
        live = store_handle(0, Value::Number(i as f64));
        assert!(
            !handle_is_live(first),
            "the stale id came back at iteration {i}"
        );
        thaw_tjs_release_handle(live);
    }
    assert_eq!(thaw_tjs_retain_handle(first), 0);
    assert_eq!(thaw_tjs_retain_handle(live), 0);
    let after = crate::host::HANDLES.with(|h| h.borrow().len());
    assert!(
        after <= before + 2,
        "{before} -> {after}: the retired slot is replaced by one new slot"
    );
}

/// Released handle slots are reused (the tables stay small under churn) and a released id stays dead
/// after its slot is handed to a new value: it cannot be retained, released again, or read as the new value.
#[test]
fn released_handle_slots_are_reused_and_old_ids_stay_dead() {
    use crate::host::{
        handle_is_live, slot, store_handle, thaw_tjs_release_handle, thaw_tjs_retain_handle,
    };
    let first = store_handle(0, Value::Number(1.0));
    assert_eq!(thaw_tjs_release_handle(first), 1);
    let second = store_handle(0, Value::Number(2.0));
    assert_ne!(first, second, "the reused slot has a new generation");
    assert_eq!(
        (first & 0xffff_ffff),
        (second & 0xffff_ffff),
        "the slot was reused"
    );
    assert!(!handle_is_live(first) && handle_is_live(second));
    assert_eq!(thaw_tjs_retain_handle(first), 0);
    assert_eq!(thaw_tjs_release_handle(first), 0);
    assert!(
        handle_is_live(second),
        "the stale release did not touch the new occupant"
    );
    assert!(matches!(slot(first as u64), Some((_, Value::Undefined))));
    assert!(matches!(slot(second as u64), Some((_, Value::Number(n))) if n == 2.0));
    thaw_tjs_release_handle(second);
    let before = crate::host::HANDLES.with(|h| h.borrow().len());
    for i in 0..100_000 {
        let id = store_handle(0, Value::Number(i as f64));
        thaw_tjs_release_handle(id);
    }
    let after = crate::host::HANDLES.with(|h| h.borrow().len());
    assert!(after <= before + 1, "{before} -> {after}");
}

// Native uncaught/unhandled reports reach the `process` listeners registered in this realm.
#[test]
fn native_reports_emit_to_registered_process_listeners() {
    use crate::host::{
        thaw_tjs_emit_rejection_handled_result, thaw_tjs_emit_uncaught_result,
        thaw_tjs_emit_unhandled_rejection_result, thaw_tjs_load_script,
    };
    use std::ffi::CString;
    let src = CString::new(
        "globalThis.seen = []; process.on('unhandledRejection', function (r) { seen.push('rej:' + r); return true; });
         process.on('uncaughtException', function (e) { seen.push('unc:' + e.message); });
         process.on('rejectionHandled', function () { seen.push('handled'); });",
    )
    .unwrap();
    assert_eq!(thaw_tjs_load_script(src.as_ptr()), 1);

    let rejection = CString::new("boom").unwrap();
    let r = thaw_tjs_emit_unhandled_rejection_result(rejection.as_ptr());
    assert!(r.error.is_null());
    assert_eq!(r.value, 1, "a registered listener handles the rejection");

    let tagged = CString::new("\u{1}Error\u{1}oops").unwrap();
    let u = thaw_tjs_emit_uncaught_result(tagged.as_ptr());
    assert!(u.error.is_null());
    assert_eq!(u.value, 1, "a registered listener handles the exception");

    let h = thaw_tjs_emit_rejection_handled_result();
    assert!(h.error.is_null());
    assert_eq!(h.value, 1);

    let probe = CString::new(
        "if (seen.join() !== 'rej:boom,unc:oops,handled') throw new Error('got ' + seen.join());",
    )
    .unwrap();
    assert_eq!(thaw_tjs_load_script(probe.as_ptr()), 1);
}

#[test]
fn native_reports_are_unhandled_without_a_process_listener() {
    use crate::host::{
        thaw_tjs_emit_uncaught_result, thaw_tjs_emit_unhandled_rejection_result,
        thaw_tjs_load_script,
    };
    use std::ffi::CString;
    let src = CString::new("globalThis.quiet = 1;").unwrap();
    assert_eq!(thaw_tjs_load_script(src.as_ptr()), 1);
    let msg = CString::new("boom").unwrap();
    let r = thaw_tjs_emit_unhandled_rejection_result(msg.as_ptr());
    assert!(r.error.is_null());
    assert_eq!(r.value, 0);
    let u = thaw_tjs_emit_uncaught_result(msg.as_ptr());
    assert!(u.error.is_null());
    assert_eq!(u.value, 0);
}

/// Each due timer gets a turn-hook checkpoint (the compiled runtime drains native promise jobs there), so a
/// promise queued by `timer-1` runs before `timer-2`, as in Node.
#[test]
fn due_timers_each_get_a_turn_hook_checkpoint() {
    use std::sync::Mutex;
    static SEEN: Mutex<Vec<String>> = Mutex::new(Vec::new());
    fn hook(it: &mut Interp) -> bool {
        let snapshot = it
            .run("events.join(',')")
            .map(|v| it.to_str(&v).to_string());
        SEEN.lock().unwrap().push(snapshot.unwrap_or_default());
        false
    }
    let mut it = Interp::new();
    it.turn_hook = Some(hook);
    it.run_main(
        "var events = []; setTimeout(() => events.push('timer-1'), 0); setTimeout(() => events.push('timer-2'), 0);",
    )
    .unwrap();
    let seen = SEEN.lock().unwrap().clone();
    assert!(
        seen.iter().any(|s| s == "timer-1"),
        "no checkpoint between timers: {seen:?}"
    );
}

/// `drain_ticks` runs only the `nextTick` queue; promise jobs stay queued until `run_jobs`.
#[test]
fn drain_ticks_runs_next_ticks_and_leaves_promise_jobs_queued() {
    let mut it = Interp::new();
    it.run("globalThis.log = []; process.nextTick(() => log.push('tick')); Promise.resolve().then(() => log.push('promise'));")
        .unwrap();
    it.drain_ticks().unwrap();
    let after_ticks = it.run("log.join(',')").unwrap();
    assert_eq!(it.to_str(&after_ticks).to_string(), "tick");
    it.run_jobs().unwrap();
    let after_jobs = it.run("log.join(',')").unwrap();
    assert_eq!(it.to_str(&after_jobs).to_string(), "tick,promise");
}

/// Node calls `uncaughtExceptionMonitor` listeners before `uncaughtException` for a thrown error.
#[test]
fn uncaught_exception_monitor_precedes_the_handler_for_a_timer_throw() {
    let mut it = Interp::new();
    it.run_main(
        "globalThis.order = []; \
         process.on('uncaughtExceptionMonitor', () => order.push('monitor')); \
         process.on('uncaughtException', () => order.push('handler')); \
         setTimeout(() => { throw new Error('boom'); }, 0);",
    )
    .unwrap();
    let order = it.run("order.join(',')").unwrap();
    assert_eq!(it.to_str(&order).to_string(), "monitor,handler");
}

/// Node: `Iterator.from` + the eager-looking helpers return the same values (checked with node 22).
#[test]
fn iterator_from_and_helpers_match_node() {
    assert_eq!(
        one("console.log(Iterator.from([1,2,3]).map(x=>x*2).toArray().join())"),
        "2,4,6"
    );
    assert_eq!(
        one("console.log(Iterator.from([1,2,3,4]).reduce((a,b)=>a+b,0), Iterator.from([1,2,3,4]).some(x=>x>3), Iterator.from([1,2,3]).every(x=>x>0), Iterator.from([1,2,3]).find(x=>x>1))"),
        "10 true true 2"
    );
    assert_eq!(
        one("console.log(Iterator.from([1,2]).flatMap(x=>[x,x*10]).toArray().join(), Iterator.from([1,2,3,4,5]).drop(2).take(2).toArray().join())"),
        "1,10,2,20 3,4"
    );
    assert_eq!(
        one("let c=0; Iterator.from([5,6]).forEach(x=>{c+=x}); console.log(c)"),
        "11"
    );
    assert_eq!(one("console.log(typeof Iterator, Object.getPrototypeOf(Iterator.prototype)===Object.prototype)"), "function true");
    assert_eq!(
        one("try { new Iterator(); } catch (e) { console.log(e.constructor.name); }"),
        "TypeError"
    );
}

/// The compiler's `Iterator.from(nativeGenerator)` hands `__thaw_iterator_from` a projected native iterator:
/// the wrapper keeps `next(value)` / `return(value)` / `throw(reason)` flowing to the native side.
#[test]
fn iterator_from_a_projected_native_generator_forwards_resume_values() {
    assert_eq!(
        one("const log = []; const source = { __thawNativeIterator: true, next() { log.push('n'); return { value: 1, done: false }; }, \
             __thawNext(v) { log.push('n' + v); return { value: v, done: false }; }, return() { return { value: 0, done: true }; }, \
             __thawReturn(v) { log.push('r' + v); return { value: v, done: true }; }, __thawThrow(v) { log.push('t' + v); return { value: 5, done: false }; } }; \
             const it = __thaw_iterator_from(source); \
             console.log(it.next().value, it.next(4).value, it.return(9).value, it.throw('boom').value, log.join(','), it instanceof Iterator)"),
        "1 4 9 5 n,n4,r9,tboom true"
    );
}

/// `JSON.parse` keeps a lone surrogate escape as that code unit (checked with node 22).
#[test]
fn json_parse_keeps_lone_surrogates() {
    assert_eq!(
        one(
            r#"console.log(JSON.stringify(JSON.parse('"\\ud800"')), JSON.parse('"a\\udc00b"').length, JSON.parse('"\\ud83d\\ude00"').length, JSON.stringify(JSON.parse('{"\\ud800":1}')))"#
        ),
        r#""\ud800" 3 2 {"\ud800":1}"#
    );
}

/// `JSON.parse` reviver context (`{ source }` of an unmodified primitive, `{}` otherwise), as node 22 prints it.
#[test]
fn json_parse_reviver_receives_the_source_text_of_primitives() {
    assert_eq!(
        one("const log = []; JSON.parse('{\"a\":9007199254740993,\"b\":[1.0,\"x\"],\"d\":null}', function (k, v, c) { log.push(k + ':' + JSON.stringify(c)); return k === 'a' ? v + 1 : v; }); console.log(log.join('|'))"),
        r#"a:{"source":"9007199254740993"}|0:{"source":"1.0"}|1:{"source":"\"x\""}|b:{}|d:{"source":"null"}|:{}"#
    );
    assert_eq!(
        one("console.log(JSON.parse('[1,2]', function (k, v, c) { if (k === '0') this[1] = 5; return k === '1' ? JSON.stringify(c) : v; })[1], JSON.parse(' \"q\" ', (k, v, c) => c.source))"),
        r#"{} "q""#
    );
}

/// ES2025+ library additions absent from Node 22 (spec text, not a node comparison): `RegExp.escape`,
/// `Iterator.concat` / `zip` / `zipKeyed`, `SuppressedError`, `DisposableStack`, `AsyncDisposableStack`.
#[test]
fn es_next_library_additions_follow_the_spec() {
    assert_eq!(
        one(
            r#"console.log(RegExp.escape("foo.bar"), RegExp.escape("foo-bar"), RegExp.escape("(foo)"), RegExp.escape("a b\n\u00a0\u2028_1"))"#
        ),
        r#"\x66oo\.bar \x66oo\x2dbar \(foo\) \x61\x20b\n\xa0\u2028_1"#
    );
    assert_eq!(
        one(
            r#"console.log(Iterator.concat([1, 2], new Set([3])).toArray().join(), JSON.stringify(Iterator.zip([[1, 2], ["a", "b", "c"]]).toArray()), JSON.stringify(Iterator.zip([[1, 2], ["a", "b", "c"]], { mode: "longest", padding: ["x", "y"] }).toArray()), JSON.stringify(Iterator.zipKeyed({ a: [1, 2], b: [3, 4] }).toArray()))"#
        ),
        r#"1,2,3 [[1,"a"],[2,"b"]] [[1,"a"],[2,"b"],["x","c"]] [{"a":1,"b":3},{"a":2,"b":4}]"#
    );
    assert_eq!(
        one(
            r#"try { Iterator.zip([[1], [1, 2]], { mode: "strict" }).toArray(); } catch (e) { console.log(e.constructor.name); }"#
        ),
        "TypeError"
    );
    assert_eq!(
        one(r#"const log = []; const s = new DisposableStack();
          s.use({ [Symbol.dispose]() { log.push("r1"); throw new Error("e1"); } });
          s.defer(() => { log.push("d"); throw new Error("e2"); });
          s.adopt(5, v => log.push("adopt" + v));
          try { s.dispose(); } catch (e) { console.log(e.constructor.name, e.error.message, e.suppressed.message, log.join(), s.disposed, Object.prototype.toString.call(s)); }"#),
        "SuppressedError e1 e2 adopt5,d,r1 true [object DisposableStack]"
    );
    assert_eq!(
        one(r#"(async () => { const a = new AsyncDisposableStack();
          a.use({ async [Symbol.asyncDispose]() { console.log("async"); } });
          a.use({ [Symbol.dispose]() { console.log("sync-fallback"); } });
          await a.disposeAsync(); })()"#),
        "sync-fallback|async"
    );
}

/// Float16Array, `Math.f16round` and `DataView` half floats (ES2025): values checked against IEEE binary16
/// (round to nearest, ties to even, straight from the double).
#[test]
fn float16_array_math_f16round_and_data_view_round_like_ieee_half() {
    assert_eq!(
        one(r#"const v = new Float16Array([1.337, 2.5, 65504, 65520, 1e-8, 2049, 5.960464477539063e-8]);
          console.log(v.length, v.BYTES_PER_ELEMENT, Array.from(v).join(), Object.prototype.toString.call(v), Float16Array.name);"#),
        "7 2 1.3369140625,2.5,65504,Infinity,0,2048,5.960464477539063e-8 [object Float16Array] Float16Array"
    );
    assert_eq!(
        one(
            r#"const dv = new DataView(new ArrayBuffer(4)); dv.setFloat16(0, 1.337, true); dv.setFloat16(2, -2.5);
          console.log(Math.f16round(0.1), Math.f16round(65519.99), dv.getFloat16(0, true), dv.getFloat16(2), new Uint8Array(dv.buffer).join());"#
        ),
        "0.0999755859375 65504 1.3369140625 -2.5 89,61,193,0"
    );
}

/// `Date.prototype.toJSON` is `null` for a non-finite time value, so `JSON.stringify` of an Invalid Date is
/// `null` (checked with node 22).
#[test]
fn invalid_date_to_json_is_null() {
    assert_eq!(
        one("console.log(new Date(NaN).toJSON(), JSON.stringify(new Date(NaN)), JSON.stringify([new Date(NaN)], (k, v) => v), JSON.stringify({ a: new Date(NaN) }), new Date(0).toJSON(), Date.prototype.toJSON.call({ valueOf() { return Infinity; } }), Date.prototype.toJSON.call({ valueOf() { return 'x'; }, toISOString() { return 'iso'; } }))"),
        "null null [null] {\"a\":null} 1970-01-01T00:00:00.000Z null iso"
    );
}

/// A Proxy in a prototype chain answers `[[Get]]` for keys the objects below it lack (checked with node 22).
#[test]
fn a_proxy_in_the_prototype_chain_answers_get() {
    assert_eq!(
        one(
            r#"const object = Proxy.revocable({}, {}).proxy; const prototype = Proxy.revocable({ inherited: 7 }, {}).proxy;
          Object.setPrototypeOf(object, prototype);
          const log = []; const traced = new Proxy({ a: 1 }, { get(t, k, r) { log.push(String(k)); return Reflect.get(t, k, r); } });
          const child = Object.create(traced); child.own = 2;
          const rev = Proxy.revocable({}, {}); const c3 = Object.create(rev.proxy); rev.revoke();
          let revoked = 'none'; try { c3.x; } catch (e) { revoked = e.constructor.name; }
          console.log(object.inherited, child.a, child.own, child.missing, log.join(), revoked);"#
        ),
        "7 1 2 undefined a,missing TypeError"
    );
}

/// `Object.defineProperties` on a Proxy defines through its `defineProperty` trap or its target (node 22).
#[test]
fn define_properties_on_a_proxy_forwards_to_the_target_and_trap() {
    assert_eq!(
        one(r#"const object = Proxy.revocable({}, {}).proxy;
          Object.defineProperties(object, { doubled: { get: () => 18 }, text: { value: "ok" } });
          const seen = []; const trapped = new Proxy({}, { defineProperty(t, k, d) { seen.push(String(k)); return Reflect.defineProperty(t, k, d); } });
          Object.defineProperties(trapped, { a: { value: 1 }, [Symbol.iterator]: { value: 2 } });
          console.log(object.doubled, object.text, seen.join(), trapped.a, trapped[Symbol.iterator]);"#),
        "18 ok a,Symbol(Symbol.iterator) 1 2"
    );
}

/// `Object.freeze` / `seal` of a Proxy reach its target through `preventExtensions` (node 22).
#[test]
fn freeze_and_seal_of_a_proxy_reach_the_target() {
    assert_eq!(
        one(
            r#"const f = Proxy.revocable({ a: 1 }, {}).proxy; const s = Proxy.revocable({ a: 1 }, {}).proxy;
          const log = []; const t = new Proxy({ a: 1 }, { preventExtensions(t) { log.push('pe'); return Reflect.preventExtensions(t); } });
          Object.freeze(t);
          let refused = 'none'; try { Object.freeze(new Proxy({}, { preventExtensions() { return false; } })); } catch (e) { refused = e.constructor.name; }
          console.log(Object.freeze(f) === f, Object.isFrozen(f), Object.isSealed(f), Object.isExtensible(f),
            Object.seal(s) === s, Object.isSealed(s), Object.isFrozen(s), Object.isExtensible(s), log.join(), Object.isFrozen(t), refused);"#
        ),
        "true true true false true true false false pe true TypeError"
    );
}

/// A Proxy trap that refuses `preventExtensions` / `setPrototypeOf` makes the `Object.*` form throw (node 22).
#[test]
fn object_forms_throw_when_a_proxy_trap_refuses() {
    assert_eq!(
        one(r#"const a = Proxy.revocable({}, { preventExtensions: () => false }).proxy;
          try { Object.preventExtensions(a); } catch (e) { console.log(e.constructor.name, e.message); }
          const b = Proxy.revocable({}, { setPrototypeOf: () => false }).proxy;
          try { Object.setPrototypeOf(b, null); } catch (e) { console.log(e.constructor.name, e.message); }
          console.log(Reflect.preventExtensions(a), Reflect.setPrototypeOf(b, null));"#),
        "TypeError 'preventExtensions' on proxy: trap returned falsish|TypeError 'setPrototypeOf' on proxy: trap returned falsish for property 'undefined'|false false"
    );
}

/// A Proxy's own keys include the target's symbols; an `ownKeys` trap result is validated (node 22).
#[test]
fn proxy_own_keys_list_symbols_and_validate_the_trap_result() {
    assert_eq!(
        one(r#"const symbolic = Proxy.revocable({ plain: 1 }, {}).proxy;
          Object.defineProperty(symbolic, Symbol.iterator, { value: 9 });
          const invalid = Proxy.revocable({ a: 1 }, { ownKeys: () => ["a", "a"] }).proxy;
          try { Reflect.ownKeys(invalid); } catch (e) { console.log(e.constructor.name, e.message); }
          const bad = new Proxy({}, { ownKeys: () => [1] });
          try { Reflect.ownKeys(bad); } catch (e) { console.log(e.constructor.name, e.message); }
          console.log(Object.getOwnPropertySymbols(symbolic).length, typeof Reflect.ownKeys(symbolic)[1], Reflect.ownKeys(symbolic).length, Object.keys(symbolic).join());"#),
        "TypeError 'ownKeys' on proxy: trap returned duplicate entries|TypeError 1 is not a valid property name|1 symbol 2 plain"
    );
}

/// A prototype cycle is a TypeError; `TypedArray.prototype.set` refuses a negative offset (node 22).
#[test]
fn prototype_cycles_and_negative_typed_set_offsets_are_refused() {
    assert_eq!(
        one(r#"const a = {}, b = {}; Object.setPrototypeOf(a, b);
          let r = [];
          try { Object.setPrototypeOf(b, a); r.push('accepted'); } catch (e) { r.push(e.constructor.name + ' ' + e.message); }
          try { b.__proto__ = a; r.push('accepted'); } catch (e) { r.push(e.constructor.name); }
          r.push(Reflect.setPrototypeOf(b, a));
          const u = new Uint8Array(4);
          try { u.set([1], -1); r.push('bad'); } catch (e) { r.push(e.constructor.name); }
          try { u.set([1, 2], 3); r.push('bad'); } catch (e) { r.push(e.constructor.name); }
          console.log(r.join('|'), u.join());"#),
        "TypeError Cyclic __proto__ value|TypeError|false|RangeError|RangeError 0,0,0,0"
    );
}

/// Helpers stay lazy: `take` ends an infinite generator and nothing runs before a consumer pulls.
#[test]
fn iterator_helpers_are_lazy() {
    assert_eq!(
        one("function* nat(){let i=0; while(true) yield i++;} console.log(nat().map(x=>x*x).filter(x=>x%2).take(3).toArray().join())"),
        "1,9,25"
    );
    assert_eq!(
        one("let n=0; const it = Iterator.from({next(){n++; return {value:n,done:false}}}).map(x=>x); console.log('before', n); console.log(it.next().value, n)"),
        "before 0|1 1"
    );
}

/// Generator and Array iterators inherit the helpers from %IteratorPrototype%. (Map/Set iterators are
/// arrays in thaw-js, so they do not inherit it yet.)
#[test]
fn builtin_iterators_inherit_iterator_prototype() {
    assert_eq!(
        one("function* g(){yield 1; yield 2;} console.log(g() instanceof Iterator, [].values() instanceof Iterator)"),
        "true true"
    );
    assert_eq!(
        one("function* g(){yield 1; yield 2;} console.log(g().map(x=>x+1).toArray().join())"),
        "2,3"
    );
}

/// Node: `Map`/`Set` `keys()`/`values()`/`entries()` return real iterator objects (not arrays), with
/// `Map Iterator`/`Set Iterator` tags and the `Iterator.prototype` helpers.
#[test]
fn map_set_iterators_are_real_iterator_objects() {
    assert_eq!(
        one(
            r#"const it=new Map([[1,2]]).keys(); const si=new Set([1]).values();
console.log(Array.isArray(it), Object.prototype.toString.call(it), it instanceof Iterator, typeof it.map, it[Symbol.iterator]()===it, Object.prototype.toString.call(si), si instanceof Iterator, Object.getPrototypeOf(new Map().entries()) === Object.getPrototypeOf(new Map().keys()));"#
        ),
        "false [object Map Iterator] true function true [object Set Iterator] true true"
    );
}

/// Node: map/set iterators are live: additions and deletions during iteration are observed, and
/// `clear()` followed by `set()` keeps the old iterator going over the new entries.
#[test]
fn map_set_iterators_are_live() {
    assert_eq!(
        one(
            r#"const m=new Map(); m.set("a",1); m.set("b",2); m.set("c",3);
const k=m.keys(), v=m.values(), e=m.entries();
console.log(k.next().value, v.next().value, JSON.stringify(e.next().value));
m.delete("b"); m.set("c",30); m.set("d",4);
console.log(k.next().value, v.next().value, JSON.stringify(e.next().value));
m.clear(); m.set("a",10);
console.log(k.next().value, v.next().value, JSON.stringify(e.next().value));
console.log(k.next().done); m.set("e",5); console.log(k.next().done);
console.log(v.next().value, JSON.stringify(e.next().value));
const seen=[]; m.forEach((x,y)=>{seen.push(y+"="+x); if(y==="a"){m.delete("e"); m.set("f",6);}}); console.log(seen.join(","));
const s=new Set([1,2,3]); const si=s.values(), se=s.entries();
console.log(si.next().value, JSON.stringify(se.next().value));
s.delete(2); s.delete(1); s.add(1); s.add(4);
console.log(si.next().value, JSON.stringify(se.next().value));
console.log(si.next().value, JSON.stringify(se.next().value));
s.clear(); s.add(5);
console.log(si.next().value, JSON.stringify(se.next().value));
const sv=[]; s.forEach(x=>{sv.push(x); if(x===5) s.add(6);}); console.log(sv.join(","));"#
        ),
        [
            r#"a 1 ["a",1]"#,
            r#"c 30 ["c",30]"#,
            r#"a 10 ["a",10]"#,
            "true",
            "true",
            r#"5 ["e",5]"#,
            "a=10,f=6",
            "1 [1,1]",
            "3 [3,3]",
            "1 [1,1]",
            "5 [5,5]",
            "5,6",
        ]
        .join("|")
    );
}

/// Node: a cursor survives deletion of an already-visited entry, and `clear()` restarts it.
#[test]
fn map_iterator_cursor_survives_delete_and_clear() {
    assert_eq!(
        one(
            r#"const m=new Map([[1,1],[2,2],[3,3]]); const it=m.keys(); console.log(it.next().value); m.delete(1); console.log(it.next().value, it.next().value, it.next().done);
const m2=new Map([['a',1]]); const it2=m2.keys(); it2.next(); m2.clear(); m2.set('b',2); console.log(it2.next().value, it2.next().done);"#
        ),
        "1|2 3 true|b true"
    );
}

/// Node: `next` on an incompatible receiver throws a TypeError; `next.call` on a real iterator works.
#[test]
fn collection_iterator_next_validates_receiver() {
    assert_eq!(
        one(
            r#"const n=new Map().keys().next; try{n()}catch(e){console.log(e instanceof TypeError)} try{n.call(new Set().values())}catch(e){console.log(e instanceof TypeError)} console.log(n.call(new Map([['x',1]]).keys()).value);"#
        ),
        "true|true|x"
    );
}

/// Node: spread over a map iterator calls its own (overridden) `next`, so its error propagates.
#[test]
fn collection_iterator_spread_honours_overridden_next() {
    assert_eq!(
        one(
            r#"const it=new Map([[1,2]]).keys(); it.next=()=>{throw new Error('next failed')}; try{[...it]}catch(e){console.log(e.message)}"#
        ),
        "next failed"
    );
}

/// Node: iterator helpers chain over map/set iterators.
#[test]
fn map_set_iterator_helpers_chain() {
    assert_eq!(
        one(
            r#"console.log(new Map([['a',1],['b',2]]).keys().map(x=>x+'!').toArray().join(), new Set([1,2,3]).values().filter(x=>x>1).take(1).toArray().join());"#
        ),
        "a!,b! 2"
    );
}

/// Node: `JSON.rawJSON` values serialize as their raw text and are frozen null-prototype objects.
#[test]
fn json_raw_json_matches_node() {
    assert_eq!(
        one("console.log(JSON.stringify({a: JSON.rawJSON('123456789012345678901234567890')}))"),
        r#"{"a":123456789012345678901234567890}"#
    );
    assert_eq!(
        one("const r = JSON.rawJSON('1'); console.log(JSON.isRawJSON(r), JSON.isRawJSON({}), Object.isFrozen(r), Object.getPrototypeOf(r)===null, r.rawJSON)"),
        "true false true true 1"
    );
    assert_eq!(
        one("try { JSON.rawJSON('{}'); } catch (e) { console.log(e.constructor.name); }"),
        "SyntaxError"
    );
}

/// `process.hrtime.bigint()` returns a monotonic BigInt of nanoseconds.
#[test]
fn process_hrtime_bigint_is_monotonic_bigint() {
    assert_eq!(
        one("const a=process.hrtime.bigint(); const b=process.hrtime.bigint(); console.log(typeof a, a > 0n, b >= a)"),
        "bigint true true"
    );
}

// A framed Error built with no package loaded (the registered error factory of a program with no JS values).
#[test]
fn thaw_tjs_error_from_tagged_handle_builds_with_no_package_loaded() {
    use crate::host::*;
    use std::ffi::CString;
    std::thread::spawn(|| {
        let framed = CString::new("\u{1}TypeError\u{1}boom").unwrap();
        let made = thaw_tjs_error_from_tagged_handle(framed.as_ptr());
        assert!(made.error.is_null());
        assert_ne!(made.value, 0);
        let key = CString::new("message").unwrap();
        assert!(thaw_tjs_get_property_result(made.value, key.as_ptr())
            .error
            .is_null());
    })
    .join()
    .unwrap();
}

/// Node: SharedArrayBuffer is its own constructor/prototype (not an ArrayBuffer), `slice` copies.
#[test]
fn shared_array_buffer_matches_node() {
    assert_eq!(
        one("const b=new SharedArrayBuffer(8); console.log(b.byteLength, b.slice(2).byteLength, b instanceof SharedArrayBuffer, b instanceof ArrayBuffer, Object.prototype.toString.call(b))"),
        "8 6 true false [object SharedArrayBuffer]"
    );
    assert_eq!(
        one("console.log(new Uint8Array(new SharedArrayBuffer(4)).length, new DataView(new SharedArrayBuffer(4), 1).byteLength)"),
        "4 3"
    );
}

/// Node: Atomics read-modify-write ops return the OLD value; store returns the stored value.
#[test]
fn atomics_return_old_value_matches_node() {
    assert_eq!(
        one("const a=new Int32Array(new SharedArrayBuffer(16)); console.log(Atomics.store(a,0,5), Atomics.add(a,0,3), Atomics.sub(a,0,2), Atomics.exchange(a,0,7), Atomics.compareExchange(a,0,7,9), Atomics.compareExchange(a,0,1,4), Atomics.load(a,0))"),
        "5 5 8 6 7 9 9"
    );
    assert_eq!(
        one("const a=new Int32Array(new SharedArrayBuffer(4)); Atomics.store(a,0,10); console.log(Atomics.and(a,0,6), Atomics.or(a,0,1), Atomics.xor(a,0,3), Atomics.load(a,0))"),
        "10 2 3 0"
    );
}

/// Node: Atomics rejects non-integer typed arrays (TypeError) and out-of-range indices (RangeError).
#[test]
fn atomics_argument_errors_match_node() {
    assert_eq!(
        one("try { Atomics.add(new Float64Array(2),0,1) } catch(e){ console.log(e.constructor.name) }"),
        "TypeError"
    );
    assert_eq!(
        one("try { Atomics.load(new Uint8ClampedArray(1),0) } catch(e){ console.log(e.constructor.name) }"),
        "TypeError"
    );
    assert_eq!(
        one(
            "try { Atomics.load(new Int32Array(1),5) } catch(e){ console.log(e.constructor.name) }"
        ),
        "RangeError"
    );
}

/// Node: Atomics.wait on the main thread returns "not-equal" or "timed-out"; notify with no waiters is 0.
#[test]
fn atomics_wait_and_notify_match_node() {
    assert_eq!(
        one("const ia=new Int32Array(new SharedArrayBuffer(8)); console.log(Atomics.wait(ia,0,1,0), Atomics.wait(ia,0,0,0), Atomics.wait(ia,0,0,5), Atomics.notify(ia,0,1))"),
        "not-equal timed-out timed-out 0"
    );
    assert_eq!(
        one("console.log(Atomics.isLockFree(4), Object.prototype.toString.call(Atomics))"),
        "true [object Atomics]"
    );
}

/// Host property predicates 3 (own and enumerable) and 4 (hide). Lookups and the `missing` key
/// must not create a property.
#[test]
fn host_property_predicates_enumerable_and_hide() {
    let mut it = Interp::new();
    assert!(it
        .run("var o = {a: 1}; Object.defineProperty(o, 'h', {value: 2, enumerable: false});")
        .is_ok());
    let o = it.lookup(&it.global.clone(), "o").unwrap();
    let pred = |it: &mut Interp, key: &str, op: u8| {
        crate::host::property_predicate_value(it, &o, key, op).ok()
    };
    assert_eq!(pred(&mut it, "a", 3), Some(1));
    assert_eq!(pred(&mut it, "h", 3), Some(0));
    assert_eq!(pred(&mut it, "missing", 3), Some(0));
    assert_eq!(pred(&mut it, "missing", 4), Some(0));
    assert_eq!(pred(&mut it, "missing", 1), Some(0));
    assert_eq!(pred(&mut it, "a", 4), Some(1));
    assert_eq!(pred(&mut it, "a", 3), Some(0));
    assert_eq!(pred(&mut it, "a", 1), Some(1));
    assert!(it.run("console.log(Object.keys(o).length, o.a);").is_ok());
    assert_eq!(it.out.join("|"), "0 1");
}

/// for-in keys (prelude operation 9): enumerable string keys along the prototype chain, with a
/// shadowing non-enumerable own property hiding the inherited name.
#[test]
fn host_for_in_keys_walk_prototype_chain_with_shadowing() {
    let mut it = Interp::new();
    assert!(it.run_sloppy(include_str!("dynamic_prelude.js")).is_ok());
    assert!(it
        .run("const p = {a: 1, b: 2, s: 3}; const o = Object.create(p); Object.defineProperty(o, 's', {value: 9, enumerable: false}); o.c = 4; console.log(__thaw_json_host_enumerate(o, 9).join(','));")
        .is_ok());
    assert_eq!(it.out.join("|"), "c,a,b");
}

/// Standard globals that thaw-hir lowers by name (`platform_globals`) must
/// exist in the thaw-js realm, or be listed here. Shrink-only: an entry is
/// removed in the PR that implements it, and a stale entry fails this test.
const ABSENT_IN_THAW_JS: &[&str] = &[];

#[test]
fn platform_globals_exist_in_thaw_js_realm_or_are_ledgered() {
    // ES typed arrays are lowered by thaw-hir's intrinsic arm, not the table.
    let names: Vec<&str> = thaw_hir::platform_globals::PLATFORM_GLOBALS
        .iter()
        .map(|(name, _)| *name)
        .chain(["BigInt64Array", "BigUint64Array"])
        .collect();
    let list = names
        .iter()
        .map(|name| format!("\"{name}\""))
        .collect::<Vec<_>>()
        .join(",");
    // `Intl` is installed only with the `intl` feature.
    let intl_gated: &[&str] = if cfg!(feature = "intl") {
        &[]
    } else {
        &["Intl"]
    };
    let expected: Vec<&str> = ABSENT_IN_THAW_JS
        .iter()
        .chain(intl_gated)
        .copied()
        .collect();
    let mut it = Interp::new();
    it.run(&format!(
        "const missing = []; for (const n of [{list}]) if (typeof globalThis[n] === 'undefined') missing.push(n); console.log(missing.join(' '));"
    ))
    .expect("probe runs");
    let missing: Vec<&str> = it
        .out
        .last()
        .expect("probe prints")
        .split_whitespace()
        .collect();
    let unexpected: Vec<&&str> = missing
        .iter()
        .filter(|name| !expected.contains(name))
        .collect();
    let stale: Vec<&&str> = expected
        .iter()
        .filter(|name| !missing.contains(name))
        .collect();
    assert!(unexpected.is_empty(), "platform globals missing from the thaw-js realm (add to ABSENT_IN_THAW_JS or implement): {unexpected:?}");
    assert!(
        stale.is_empty(),
        "ABSENT_IN_THAW_JS entries now exist; remove them: {stale:?}"
    );
}

// ----- `new` on host callbacks, named non-constructor errors, host own-property predicates (PR-C) -----

/// A host-callback native as `callback_value` builds it: marked `@@hostcb`, returns `ret`.
fn hostcb_native(it: &mut Interp, ret: Option<Obj>) -> Value {
    let f = it.native(move |_, _, _| Ok(ret.clone().map_or(Value::Undefined, Value::Object)));
    if let Value::Object(o) = &f {
        put_hidden(o, "@@hostcb", Value::Bool(true));
    }
    f
}

#[test]
fn construct_host_callback_returning_undefined_yields_fresh_object() {
    let mut it = Interp::new();
    let f = hostcb_native(&mut it, None);
    let r = it.construct(&f, &[]).unwrap();
    let Value::Object(ro) = &r else {
        panic!("expected object")
    };
    assert!(matches!(&*ro.kind.borrow(), Kind::Plain));
    let proto_is_object_proto = ro
        .proto
        .borrow()
        .as_ref()
        .is_some_and(|p| Rc::ptr_eq(p, &it.object_proto));
    assert!(proto_is_object_proto);
}

#[test]
fn construct_host_callback_returning_object_yields_that_object() {
    let mut it = Interp::new();
    let target = it.plain();
    let f = hostcb_native(&mut it, Some(target.clone()));
    let r = it.construct(&f, &[]).unwrap();
    assert!(matches!(&r, Value::Object(o) if Rc::ptr_eq(o, &target)));
}

#[test]
fn construct_host_callback_takes_prototype_from_new_target() {
    let mut it = Interp::new();
    let f = hostcb_native(&mut it, None);
    let proto = it.plain();
    let nt = it.plain();
    put(&nt, "prototype", Value::Object(proto.clone()));
    let r = it.construct_with(&f, &[], &Value::Object(nt)).unwrap();
    let Value::Object(ro) = &r else {
        panic!("expected object")
    };
    assert!(ro
        .proto
        .borrow()
        .as_ref()
        .is_some_and(|p| Rc::ptr_eq(p, &proto)));
}

#[test]
fn construct_non_constructors_name_the_callee() {
    assert_eq!(
        one("const f = () => 1; try { new f(); } catch (e) { console.log(e.message); }\n\
             const o = { m() {}, async am() {} }; try { new o.m(); } catch (e) { console.log(e.message); }\n\
             async function af() {} try { new af(); } catch (e) { console.log(e.message); }\n\
             const ae = async function () {}; try { new ae(); } catch (e) { console.log(e.message); }\n\
             try { new (() => 1)(); } catch (e) { console.log(e.message); }\n\
             try { new (function* g() {})(); } catch (e) { console.log(e.message); }\n\
             class C { k() {} } try { new C.prototype.k(); } catch (e) { console.log(e.message); }\n\
             function plain() { return 1; } console.log(typeof new plain());\n\
             function* gg() {} try { new gg(); } catch (e) { console.log(e.message); }"),
        "f is not a constructor|o.m is not a constructor|af is not a constructor|ae is not a constructor|(intermediate value) is not a constructor|(intermediate value) is not a constructor|C.prototype.k is not a constructor|object|gg is not a constructor"
    );
}

/// `[Symbol.toPrimitive]` hints and the non-callable rejection, values recorded with Node 22.23.1.
#[test]
fn symbol_to_primitive_hints_match_node() {
    assert_eq!(
        one("class Q { [Symbol.toPrimitive](h) { return 'Q:' + h; } } var q = new Q(); console.log(q + '', `${q}`, q * 1, String(q), q == 'Q:default', q < 'R');"),
        "Q:default Q:string NaN Q:string true true"
    );
    assert_eq!(
        one("class Qn { [Symbol.toPrimitive](h) { return h === 'number' ? 7 : 'S'; } } var qn = new Qn(); console.log(qn * 2, qn + '', qn == 7, +qn, `${qn}`, qn > 6);"),
        "14 S false 7 S true"
    );
    assert_eq!(
        one("var bad = { [Symbol.toPrimitive]: 5 }; try { bad + 1 } catch (e) { console.log(e.constructor.name) }"),
        "TypeError"
    );
}

// Cyclic arrays/objects in native walks (Array.prototype.join and its callers, inspect).
// A reference back to an array still being joined is the empty string (ES Array.prototype.join);
// inspect prints `[Circular *1]` and marks the target `<ref *1>`, as Node does.

#[test]
fn cyclic_array_join_is_empty_at_the_cycle() {
    assert_eq!(
        one(
            r#"var a=[1,2]; a.push(a); console.log(JSON.stringify([String(a), a.join("-"), ""+a, `${a}`, String(Number(a))]))"#
        ),
        r#"["1,2,","1-2-","1,2,","1,2,","NaN"]"#
    );
}

#[test]
fn cyclic_array_nested_and_mutual_join() {
    assert_eq!(
        one(
            r#"var p=[1],q=[p]; p.push(q); var x=[1,[2]]; x[1].push(x); console.log(JSON.stringify([String(p),String(q),String(x),[x].toString()]))"#
        ),
        r#"["1,","1,","1,2,","1,2,"]"#
    );
}

#[test]
fn cyclic_array_join_with_separators() {
    assert_eq!(
        one(
            r#"var m=[1,2,3]; m.push(m); console.log(JSON.stringify(m.join(", ") + " ; " + m.join("")))"#
        ),
        r#""1, 2, 3,  ; 123""#
    );
}

#[test]
fn cyclic_array_json_and_flat_errors() {
    assert_eq!(
        one(r#"var a=[1]; a.push(a); try { JSON.stringify(a) } catch (e) { console.log(e.name, e.message.split("\n")[0]) } try { a.flat(Infinity) } catch (e) { console.log(e.name, e.message) }"#),
        "TypeError Converting circular structure to JSON|RangeError Maximum call stack size exceeded"
    );
}

#[test]
fn host_own_predicate_consults_proxy_descriptor_trap() {
    let mut it = Interp::new();
    it.run(
        "var zp = new Proxy({}, { getOwnPropertyDescriptor(t, k) { \
         return k === 'v' ? { value: 1, enumerable: true, configurable: true } : undefined; } });\n\
         var za = [1, 2]; var zo = { a: 1 };",
    )
    .unwrap();
    let get = |it: &mut Interp, n: &str| it.lookup(&it.global.clone(), n).unwrap();
    let zp = get(&mut it, "zp");
    let za = get(&mut it, "za");
    let zo = get(&mut it, "zo");
    // own (1) and own-enumerable (3) answers, as Node: the trap's `v` is own and enumerable
    assert_eq!(
        crate::host::property_predicate_value(&mut it, &zp, "v", 1).unwrap(),
        1
    );
    assert_eq!(
        crate::host::property_predicate_value(&mut it, &zp, "v", 3).unwrap(),
        1
    );
    assert_eq!(
        crate::host::property_predicate_value(&mut it, &zp, "w", 1).unwrap(),
        0
    );
    assert_eq!(
        crate::host::property_predicate_value(&mut it, &za, "1", 1).unwrap(),
        1
    );
    assert_eq!(
        crate::host::property_predicate_value(&mut it, &za, "5", 1).unwrap(),
        0
    );
    assert_eq!(
        crate::host::property_predicate_value(&mut it, &zo, "a", 1).unwrap(),
        1
    );
    assert_eq!(
        crate::host::property_predicate_value(&mut it, &zo, "a", 3).unwrap(),
        1
    );
    assert_eq!(
        crate::host::property_predicate_value(&mut it, &zo, "b", 1).unwrap(),
        0
    );
}

#[test]
fn cyclic_array_structured_clone_keeps_the_cycle() {
    assert_eq!(
        one(r#"var a=[1,2]; a.push(a); var c=structuredClone(a); console.log(c.length, c[2]===c)"#),
        "3 true"
    );
}

#[test]
fn cyclic_values_inspect_as_circular() {
    assert_eq!(
        one(r#"var a=[1,2]; a.push(a); console.log(a); var o={n:1}; o.self=o; console.log(o)"#),
        "<ref *1> [ 1, 2, [Circular *1] ]|<ref *1> { n: 1, self: [Circular *1] }"
    );
}

#[test]
fn bound_function_called_inside_a_promise_executor_is_called_not_constructed() {
    // `new Promise` marks the native constructor call; a bound function run by its executor must not read that mark as `new bound()`
    assert_eq!(
        one("let r = 0; const o = { m() { r = 1; } }; new Promise(() => { const b = o.m.bind(o); b(); }); console.log(r);"),
        "1"
    );
}

// A native constructor's `constructing` mark must reach only that constructor's own entry, never the natives it calls back into.
fn run_loop_checked(src: &str) -> Vec<String> {
    let mut it = Interp::new();
    it.run(src).expect("script runs");
    it.run_event_loop().expect("event loop runs");
    std::mem::take(&mut it.out)
}

#[test]
fn bound_native_as_promise_executor_is_called_not_constructed() {
    assert_eq!(
        run_loop_checked("new Promise(console.log.bind(console, 'x')); console.log('after');"),
        vec!["x [Function (anonymous)] [Function (anonymous)]", "after"]
    );
}

#[test]
fn unbound_native_as_promise_executor_is_called_not_constructed() {
    assert_eq!(
        run_loop_checked("new Promise(console.log); console.log('after');"),
        vec!["[Function (anonymous)] [Function (anonymous)]", "after"]
    );
}

#[test]
fn bound_native_as_another_natives_promise_executor_is_called() {
    assert_eq!(
        run_loop_checked("new Promise(Math.max.bind(null, 1)); console.log('after');"),
        vec!["after"]
    );
}

#[test]
fn bound_native_callback_run_by_a_native_inside_a_promise_executor_is_called() {
    assert_eq!(
        run_loop_checked(
            "new Promise(Array.prototype.forEach.bind([1], console.log.bind(console, 'y'))); console.log('after');"
        ),
        vec!["y 1 0 [ 1 ]", "after"]
    );
}

#[test]
fn string_html_methods_escape_and_wrap_like_node() {
    assert_eq!(
        one(
            r#"console.log('a'.anchor('x"y'), 'a'.fontsize(3), 'a'.link('u'), 'a'.big(), 'a'.bold(), 'a'.fixed(), 'a'.italics(), 'a'.small(), 'a'.strike(), 'a'.sub(), 'a'.sup(), 'a'.blink(), 'a'.fontcolor('red'));"#
        ),
        r#"<a name="x&quot;y">a</a> <font size="3">a</font> <a href="u">a</a> <big>a</big> <b>a</b> <tt>a</tt> <i>a</i> <small>a</small> <strike>a</strike> <sub>a</sub> <sup>a</sup> <blink>a</blink> <font color="red">a</font>"#
    );
    assert_eq!(
        one("console.log(String.prototype.anchor.length, String.prototype.anchor.name, String.prototype.fontsize.length, String.prototype.bold.length, String.prototype.toWellFormed.length, String.prototype.toWellFormed.name);"),
        "1 anchor 1 0 0 toWellFormed"
    );
    assert_eq!(
        one("try { String.prototype.bold.call(null); } catch (e) { console.log(e instanceof TypeError); }"),
        "true"
    );
}

#[test]
fn string_is_and_to_well_formed_handle_lone_surrogates() {
    assert_eq!(
        one(
            r#"console.log('a\ud800'.isWellFormed(), '😀'.isWellFormed(), '\ude00a'.isWellFormed(), 'a'.isWellFormed());"#
        ),
        "false true false true"
    );
    assert_eq!(
        one(
            r#"console.log('a\ud800'.toWellFormed() === 'a\ufffd', '\ude00a'.toWellFormed() === '\ufffda', '\ud83d\ude00'.toWellFormed() === '\u{1F600}', 'a\ud800b'.toWellFormed().length);"#
        ),
        "true true true 3"
    );
}

#[test]
fn string_prototype_length_is_zero_and_boxed_length_wins() {
    assert_eq!(
        one(
            r#"var d = Object.getOwnPropertyDescriptor(String.prototype, 'length'); console.log(String.prototype.length, new String('ab').length, 'abc'.length, d.writable, d.enumerable, d.configurable);"#
        ),
        "0 2 3 false false false"
    );
}

#[test]
fn array_from_async_matches_node_for_each_source_shape() {
    let (out, _) = main_run(
        r#"(async () => {
  console.log(JSON.stringify(await Array.fromAsync([1, Promise.resolve(2)])));
  async function* g() { yield 'x'; yield await Promise.resolve('y'); }
  console.log(JSON.stringify(await Array.fromAsync(g())));
  console.log(JSON.stringify(await Array.fromAsync({ length: 2, 0: 'a', 1: 'b' })));
  console.log(JSON.stringify(await Array.fromAsync([1, 2, 3], async (v, i) => v * 10 + i)));
  console.log(JSON.stringify(await Array.fromAsync([Promise.resolve(1), 2], (v) => Promise.resolve(v + 1))));
  console.log(JSON.stringify(await Array.fromAsync(5)));
  console.log(JSON.stringify(await Array.fromAsync(new Set([7, 8]))));
  console.log(JSON.stringify(await Array.fromAsync([1, 2], function (v) { return this.k + v; }, { k: 5 })));
  try { await Array.fromAsync([Promise.reject(new Error('boom'))]); } catch (e) { console.log('rej', e.message); }
  try { await Array.fromAsync([1], 5); } catch (e) { console.log(e.name); }
  const order = []; const p = Array.fromAsync([1]); order.push('sync'); Promise.resolve().then(() => order.push('micro')); await p; console.log(order.join(','));
  console.log(Array.fromAsync.length, Array.fromAsync.name, 'prototype' in Array.fromAsync);
})();"#,
    );
    assert_eq!(
        out.join("|"),
        "[1,2]|[\"x\",\"y\"]|[\"a\",\"b\"]|[10,21,32]|[2,3]|[]|[7,8]|[6,7]|rej boom|TypeError|sync,micro|1 fromAsync false"
    );
}

#[test]
fn buffer_of_copy_bytes_from_and_species_match_node() {
    let (out, _) = main_run(
        r#"console.log(Buffer.of(1, 2).toString('hex'), Buffer.of.length, Buffer.of.name, Buffer.of(256, -1, 3.7, '5').toString('hex'), Buffer.of().length);
const e = (f) => { try { f(); return 'no'; } catch (x) { return x.name + ' ' + x.code; } };
console.log(Buffer.copyBytesFrom(new Uint16Array([1, 2, 3]), 1, 1).toString('hex'), Buffer.copyBytesFrom(new Uint16Array([1, 2, 3])).length, Buffer.copyBytesFrom(new Uint8Array([9, 8, 7]), 1, 5).toString('hex'), Buffer.copyBytesFrom(new Uint8Array([9, 8, 7]), 5).length, Buffer.copyBytesFrom(new Float32Array([1.5]), 0, 1).toString('hex'));
const u = new Uint8Array([1, 2, 3]); const c = Buffer.copyBytesFrom(u); c[0] = 99; console.log(u[0], c.constructor === Buffer, Buffer.copyBytesFrom(new Uint8Array([1, 2, 3]), 0, 2) instanceof Buffer);
console.log(e(() => Buffer.copyBytesFrom([1, 2])), '|', e(() => Buffer.copyBytesFrom(new DataView(new ArrayBuffer(4)))), '|', e(() => Buffer.copyBytesFrom(new Uint8Array(2), -1)), '|', e(() => Buffer.copyBytesFrom(new Uint8Array(2), 0, -1)));
console.log(Buffer.copyBytesFrom.length, Buffer.copyBytesFrom.name, typeof Buffer.copyBytesFrom.prototype);
const d = Object.getOwnPropertyDescriptor(Buffer, Symbol.species);
console.log(typeof Buffer[Symbol.species], Buffer[Symbol.species] === Buffer, Buffer[Symbol.species].name, Buffer.from([1, 2]).slice(0, 1) instanceof Buffer, Buffer.from([1, 2]).subarray(1).constructor === Buffer);
console.log(d.get.name, d.get.length, d.set, d.enumerable, d.configurable, 'prototype' in d.get);"#,
    );
    assert_eq!(
        out.join("|"),
        "0102 0 of 00ff0305 0|0200 6 0807 0 0000c03f|1 true true|TypeError ERR_INVALID_ARG_TYPE | TypeError ERR_INVALID_ARG_TYPE | RangeError ERR_OUT_OF_RANGE | RangeError ERR_OUT_OF_RANGE|3 copyBytesFrom object|function false FastBuffer true true|get 0 undefined false true false"
    );
}

#[test]
fn url_create_and_revoke_object_url_match_node() {
    assert_eq!(
        one(
            r#"const b = new Blob(['hi']); const u = URL.createObjectURL(b);
const e = (f) => { try { f(); return 'no'; } catch (x) { return x.name + ' ' + x.code; } };
console.log(typeof u, u.startsWith('blob:nodedata:'), u.length, URL.revokeObjectURL(u), URL.createObjectURL(b) !== u);
console.log(e(() => URL.createObjectURL({})), e(() => URL.createObjectURL('x')), e(() => URL.revokeObjectURL()), URL.revokeObjectURL('blob:nodedata:nope'));
console.log(URL.createObjectURL.length, URL.createObjectURL.name, URL.revokeObjectURL.length, URL.revokeObjectURL.name, typeof URL.createObjectURL.prototype, URL.createObjectURL.prototype.constructor === URL.createObjectURL);"#
        ),
        "string true 50 undefined true|TypeError ERR_INVALID_ARG_TYPE TypeError ERR_INVALID_ARG_TYPE TypeError ERR_MISSING_ARGS undefined|1 createObjectURL 1 revokeObjectURL object true"
    );
}

#[test]
fn event_phase_constants_are_on_the_constructor_only() {
    assert_eq!(
        one(
            r#"console.log(Event.NONE, Event.CAPTURING_PHASE, Event.AT_TARGET, Event.BUBBLING_PHASE, Event.prototype.NONE, JSON.stringify(Object.getOwnPropertyDescriptor(Event, 'AT_TARGET')));"#
        ),
        "0 1 2 3 undefined {\"value\":2,\"writable\":false,\"enumerable\":true,\"configurable\":false}"
    );
}

#[test]
fn global_object_has_global_to_string_tag_only_in_the_host_realm() {
    assert_eq!(
        one(
            r#"console.log(Object.prototype.toString.call(globalThis), JSON.stringify(Object.getOwnPropertyDescriptor(globalThis, Symbol.toStringTag)));"#
        ),
        "[object global] {\"value\":\"global\",\"writable\":false,\"enumerable\":false,\"configurable\":true}"
    );
}

/// gOPD / hasOwnProperty / Object.hasOwn / propertyIsEnumerable on a key that is not an own property
/// must not run an inherited accessor (the receiver would be the inspected object, the result discarded).
#[test]
fn descriptor_lookup_does_not_invoke_inherited_getters() {
    let src = r#"
      var calls = 0, seen = [];
      var P = {};
      Object.defineProperty(P, 'value', { get() { calls++; seen.push(this === t); return 1; }, configurable: true });
      var t = Object.create(P); t.n = 1;
      var px = new Proxy(t, {});
      console.log(Object.getOwnPropertyDescriptor(t, 'value'), Object.prototype.hasOwnProperty.call(t, 'value'), Object.hasOwn(t, 'value'), t.propertyIsEnumerable('value'), Object.getOwnPropertyDescriptor(px, 'value'), Object.prototype.hasOwnProperty.call(px, 'value'), Object.hasOwn(px, 'value'), px.propertyIsEnumerable('value'), calls, seen.length);
      Object.defineProperty(Array.prototype, 'tag', { get() { calls++; return 1; }, configurable: true });
      var a = [1, 2];
      console.log(Object.getOwnPropertyDescriptor(a, 'tag'), Object.prototype.hasOwnProperty.call(a, 'tag'), Object.hasOwn(a, 'tag'), a.propertyIsEnumerable('tag'), Object.getOwnPropertyDescriptor([], 'map'), calls);
      delete Array.prototype.tag;
    "#;
    // Node 22 prints the same two lines.
    assert_eq!(
        run(src),
        vec![
            "undefined false false false undefined false false false 0 0",
            "undefined false false false undefined 0",
        ]
    );
}

/// Array index / length descriptors are served from the array items and keep their attributes.
/// Node 22 output for `[1,,3]['1']` is undefined (a hole), `[5]['length']` and `[5]['0']` as printed.
#[test]
fn array_index_and_length_descriptors_are_unchanged() {
    let src = r#"
      console.log(JSON.stringify(Object.getOwnPropertyDescriptor([1,,3], '1')));
      console.log(JSON.stringify(Object.getOwnPropertyDescriptor([5], 'length')));
      console.log(JSON.stringify(Object.getOwnPropertyDescriptor([5], '0')));
    "#;
    assert_eq!(
        run(src),
        vec![
            "undefined",
            r#"{"value":1,"writable":true,"enumerable":false,"configurable":false}"#,
            r#"{"value":5,"writable":true,"enumerable":true,"configurable":true}"#,
        ]
    );
}

// node:test mock timers (Node 22 MockTimers semantics) on the thaw-js prelude. Each body is shared with the
// Node run that pinned its expected line; the thaw header maps `mock.timers` onto the host globals.
const MOCK_TIMERS_THAW_HEADER: &str = r#"var clock = null;
var mock = { timers: {
  enable: function (o) { clock = __thaw_test_mock_timers_enable(o); },
  tick: function (ms) { __thaw_test_mock_timers_tick(clock, ms); },
  runAll: function () { __thaw_test_mock_timers_run_all(clock); },
  setTime: function (ms) { __thaw_test_mock_timers_set_time(clock, ms); },
  reset: function () { if (clock) __thaw_test_mock_timers_reset(clock); clock = null; }
} };
"#;

fn mock_timers_case(body: &str) -> String {
    one(&format!("{MOCK_TIMERS_THAW_HEADER}{body}"))
}

const MOCK_TIMERS_ORDER: &str = r#"const out = [];
const log = (...a) => out.push(a.map(x => typeof x === 'string' ? x : JSON.stringify(x)).join(' '));
mock.timers.enable({ apis: ['setTimeout', 'setInterval', 'setImmediate', 'Date'], now: 1000 });
log('enabled', Date.now(), new Date().getTime(), typeof Date());
const t = setTimeout((a, b) => log('timeout', a, b, Date.now()), 100, 'x', 'y');
log(typeof t, t.constructor.name, typeof t.ref, typeof t.hasRef, t.hasRef(), typeof t[Symbol.toPrimitive]);
let n = 0;
const iv = setInterval(() => { log('iv', ++n, Date.now()); if (n === 3) clearInterval(iv); }, 50);
const imm = setImmediate(() => log('imm', Date.now()));
log(imm.constructor.name);
const t2 = setTimeout(() => log('cancelled'), 10);
clearTimeout(t2);
mock.timers.tick(49); log('after49');
mock.timers.tick(1); log('after50');
mock.timers.tick(50); log('after100');
mock.timers.tick(100); log('after200');
setTimeout(() => log('nested1'), 10);
setTimeout(() => { log('nested2'); setTimeout(() => log('nested3'), 5); }, 10);
mock.timers.runAll(); log('runAll now', Date.now());
let k = 0;
const iv2 = setInterval(() => { k++; }, 10);
mock.timers.runAll(); log('runAll interval k', k);
clearInterval(iv2);
const args = [];
setTimeout((...xs) => args.push(xs.length), 1, 1, 2, 3);
mock.timers.tick(1); log('args', args.join(','));
const cleared = [];
const ci = setInterval(() => cleared.push(Date.now()), 5);
mock.timers.tick(12); clearInterval(ci); mock.timers.tick(20); log('interval cleared', cleared.join(','));
mock.timers.reset();
console.log(out.join('|'));
"#;

const MOCK_TIMERS_DATE: &str = r#"const out = [];
const log = (...a) => out.push(a.map(x => typeof x === 'string' ? x : JSON.stringify(x)).join(' '));
const realDate = Date;
log('real', Date.now() > 1e12);
mock.timers.enable({ apis: ['Date'], now: 1000 });
log('date only', Date.now(), new Date().getTime(), Date.UTC(2000, 0, 1), Date.parse('2000-01-01'), new Date(5).getTime(), typeof Date());
mock.timers.setTime(5000); log('setTime', Date.now());
mock.timers.reset();
log('reset', Date === realDate, Date.now() > 1e12);
mock.timers.enable({ apis: ['setTimeout'] });
log('timeout-only date real', Date.now() > 1e12);
let fired = false;
setImmediate(() => { fired = true; });
mock.timers.tick(10);
log('immediate not mocked', fired);
mock.timers.reset();
mock.timers.enable({ now: new Date(7) });
log('now Date object', Date.now());
mock.timers.reset();
mock.timers.enable({ now: 5 });
mock.timers.setTime();
log('setTime default', Date.now());
mock.timers.tick();
log('tick default', Date.now());
mock.timers.tick(1.5);
log('tick fraction', Date.now());
mock.timers.reset();
console.log(out.join('|'));
"#;

const MOCK_TIMERS_ERRORS: &str = r#"const out = [];
const show = (l, f) => { try { const r = f(); out.push(l + ' ok ' + (r === undefined ? '' : JSON.stringify(r))); } catch (e) { out.push(l + ' ' + e.name + ' ' + e.code + ' | ' + e.message); } };
show('tick before', () => mock.timers.tick(1));
show('setTime before', () => mock.timers.setTime(1));
show('runAll before', () => mock.timers.runAll());
show('reset before', () => mock.timers.reset());
show('enable bogus', () => mock.timers.enable({ apis: ['bogus'] }));
mock.timers.reset();
show('enable apis str', () => mock.timers.enable({ apis: 'setTimeout' }));
mock.timers.reset();
show('enable now str', () => mock.timers.enable({ now: 'abc' }));
mock.timers.reset();
show('enable now neg', () => mock.timers.enable({ now: -1 }));
mock.timers.reset();
show('enable now NaN', () => mock.timers.enable({ now: NaN }));
mock.timers.reset();
mock.timers.enable({ now: 5 });
show('tick -1', () => mock.timers.tick(-1));
show('setTime -1', () => mock.timers.setTime(-1));
show('setTime str', () => mock.timers.setTime('x'));
show('tick 1.5', () => { mock.timers.tick(1.5); return Date.now(); });
mock.timers.reset();
show('tick after reset', () => mock.timers.tick(1));
console.log(out.join('|'));
"#;

const MOCK_TIMERS_HANDLES: &str = r#"const out = [];
const log = (...a) => out.push(a.map(x => typeof x === 'string' ? x : JSON.stringify(x)).join(' '));
mock.timers.enable({ apis: ['setTimeout', 'setImmediate', 'Date'], now: 0 });
const h = setTimeout(() => log('h fired', Date.now()), 10);
log('ref', h.ref() === h, h.unref() === h, h.hasRef());
h.ref();
log('hasRef after ref', h.hasRef());
const c = setTimeout(() => log('cleared fired'), 3);
clearTimeout(c);
const im = setImmediate(() => log('imm', Date.now()));
im.unref();
log('imm hasRef', im.hasRef());
mock.timers.tick(9); log('after 9');
mock.timers.tick(1); log('after 10');
mock.timers.tick(5); log('after 15');
mock.timers.reset();
console.log(out.join('|'));
"#;

#[test]
fn mock_timers_fires_in_due_order_with_clock_at_target() {
    assert_eq!(
        mock_timers_case(MOCK_TIMERS_ORDER),
        r#"enabled 1000 1000 string|object Timeout function function true undefined|Timeout|imm 1049|after49|iv 1 1050|after50|timeout x y 1100|iv 2 1100|after100|iv 3 1200|after200|nested1|nested2|runAll now 1210|nested3|runAll interval k 1|args 3|interval cleared 1233,1233"#
    );
}

/// createHook enable/disable registers the native promise sink with the runtime, and disable clears it.
#[test]
fn async_hooks_enable_registers_the_native_promise_sink() {
    let src = "var A = __thaw_async_hooks_exports; var h = A.createHook({ init: function () {} }); h.enable(); h.disable();";
    run_loop(src);
    let sets = crate::host::TEST_ASYNC_HOOK_SET.with(|sets| sets.borrow().clone());
    assert_eq!(sets.len(), 2, "enable then disable: {sets:?}");
    assert_eq!(sets[0].0, 1);
    assert_ne!(sets[0].1, 0, "enable passes the sink");
    assert_eq!(sets[1], (0, 0));
}

/// The id-only native entry shares the realm's id counter and scope stack with realm promises.
#[test]
fn async_hooks_native_entry_maps_keys_to_ids_and_scopes() {
    let src = r#"var A = __thaw_async_hooks_exports; var out = [];
A.createHook({
  init: function (id, type, trig) { out.push('init ' + id + ' ' + type + ' ' + trig); },
  before: function (id) { out.push('before ' + id); },
  after: function (id) { out.push('after ' + id); },
  promiseResolve: function (id) { out.push('resolve ' + id); },
}).enable();
__thaw_async_hooks_native(0, 77, 0);
__thaw_async_hooks_native(0, 78, 77);
__thaw_async_hooks_native(1, 78, 0);
__thaw_async_hooks_native(2, 78, 0);
__thaw_async_hooks_native(3, 77, 0);
__thaw_async_hooks_native(1, 99, 0);
console.log(out.join('|'));"#;
    assert_eq!(
        run_loop(src),
        "init 2 PROMISE 1|init 3 PROMISE 2|before 3|after 3|resolve 2"
    );
}

// Native reactions (compiled awaits, then, catch, finally) report their subscriber's frame under the reaction key
// (kind 4); kinds 1 and 2 swap it in around the resume. The script plays the runtime's side of that protocol.
// Red before: the frame was lost, so each resume read the store of whoever was current.
#[test]
fn async_frames_native_reactions_resume_in_their_subscriber_store() {
    let src = r#"var A = __thaw_async_hooks_exports; var als = new A.AsyncLocalStorage(); var out = [];
als.run('A', function () { __thaw_async_hooks_native(4, 501, 0); });
als.run('B', function () { __thaw_async_hooks_native(4, 502, 0); });
__thaw_async_hooks_native(1, 502, 0); out.push('502:' + als.getStore()); __thaw_async_hooks_native(2, 502, 0);
__thaw_async_hooks_native(1, 501, 0); out.push('501:' + als.getStore()); __thaw_async_hooks_native(2, 501, 0);
out.push('outside:' + als.getStore());
console.log(out.join('|'));"#;
    assert_eq!(run_loop(src), "502:B|501:A|outside:undefined");
}

// A reaction subscribed outside any store resumes outside, even when a store is current at resume; the resume
// restores the store that was current before it.
#[test]
fn async_frames_native_resume_without_a_subscriber_store_restores_the_previous_frame() {
    let src = r#"var A = __thaw_async_hooks_exports; var als = new A.AsyncLocalStorage(); var out = [];
__thaw_async_hooks_native(4, 601, 0);
als.run('C', function () {
  __thaw_async_hooks_native(1, 601, 0); out.push('601:' + als.getStore()); __thaw_async_hooks_native(2, 601, 0);
  out.push('after:' + als.getStore());
});
console.log(out.join('|'));"#;
    assert_eq!(run_loop(src), "601:undefined|after:C");
}

// A nested resume (a reaction that resumes while another one is still running) restores its own predecessor.
#[test]
fn async_frames_native_nested_resumes_unwind_in_order() {
    let src = r#"var A = __thaw_async_hooks_exports; var als = new A.AsyncLocalStorage(); var out = [];
als.run('P', function () { __thaw_async_hooks_native(4, 701, 0); });
als.run('Q', function () { __thaw_async_hooks_native(4, 702, 0); });
__thaw_async_hooks_native(1, 701, 0);
out.push('701:' + als.getStore());
__thaw_async_hooks_native(1, 702, 0); out.push('702:' + als.getStore()); __thaw_async_hooks_native(2, 702, 0);
out.push('back:' + als.getStore());
__thaw_async_hooks_native(2, 701, 0);
out.push('done:' + als.getStore());
console.log(out.join('|'));"#;
    assert_eq!(run_loop(src), "701:P|702:Q|back:P|done:undefined");
}

// The native sink is asked to report reaction contexts once an AsyncLocalStorage exists, never for a program
// that only uses createHook or plain promises.
#[test]
fn async_frames_native_sink_is_requested_only_by_an_async_local_storage() {
    crate::host::TEST_ASYNC_FRAMES_SET.with(|sets| sets.borrow_mut().clear());
    run_loop("var A = __thaw_async_hooks_exports; A.createHook({ init: function () {} }).enable(); Promise.resolve(1).then(function () {});");
    let requested = crate::host::TEST_ASYNC_FRAMES_SET.with(|sets| sets.borrow().clone());
    assert!(
        requested.is_empty(),
        "createHook and promises ask for no frames: {requested:?}"
    );
    run_loop(
        "var A = __thaw_async_hooks_exports; new A.AsyncLocalStorage(); new A.AsyncLocalStorage();",
    );
    let requested = crate::host::TEST_ASYNC_FRAMES_SET.with(|sets| sets.borrow().clone());
    assert_eq!(
        requested,
        vec![1],
        "one request per realm, however many stores it makes"
    );
}

#[test]
fn mock_timers_date_mocking_setime_reset_and_apis_filter() {
    assert_eq!(
        mock_timers_case(MOCK_TIMERS_DATE),
        r#"real true|date only 1000 1000 946684800000 946684800000 5 string|setTime 5000|reset true true|timeout-only date real true|immediate not mocked false|now Date object 7|setTime default 0|tick default 1|tick fraction 2.5"#
    );
}

// The compiled lane's mock cell (`thaw_mock_clock_set`/`clear`) follows the mocked Date: enable, tick, setTime and
// reset all sync it, and a clock that does not mock Date leaves the wall clock in place.
#[test]
fn mock_timers_date_clock_cell_follows_enable_tick_set_time_reset() {
    use crate::web_test_mock_timers::recorded_native_clock;
    let mut it = Interp::new();
    let steps = [
        (
            "mock.timers.enable({ apis: ['Date'], now: 1000 });",
            Some(Some(1000.0)),
        ),
        ("mock.timers.tick(5);", Some(Some(1005.0))),
        ("mock.timers.setTime(7000);", Some(Some(7000.0))),
        ("mock.timers.reset();", Some(None)),
        ("mock.timers.enable({ apis: ['setTimeout'] });", Some(None)),
        ("mock.timers.reset();", Some(None)),
    ];
    assert!(it.run(MOCK_TIMERS_THAW_HEADER).is_ok());
    for (step, expected) in steps {
        assert!(it.run(step).is_ok(), "step failed: {step}");
        assert_eq!(recorded_native_clock(), expected, "after {step}");
    }
}

#[test]
fn mock_timers_host_errors_carry_node_codes_and_messages() {
    assert_eq!(
        mock_timers_case(MOCK_TIMERS_ERRORS),
        r#"tick before Error ERR_INVALID_STATE | Invalid state: You should enable MockTimers first by calling the .enable function|setTime before Error ERR_INVALID_STATE | Invalid state: You should enable MockTimers first by calling the .enable function|runAll before Error ERR_INVALID_STATE | Invalid state: You should enable MockTimers first by calling the .enable function|reset before ok |enable bogus TypeError ERR_INVALID_ARG_VALUE | The property 'options.apis' option bogus is not supported. Received 'bogus'|enable apis str TypeError ERR_INVALID_ARG_TYPE | The "options.apis" property must be an instance of Array. Received type string ('setTimeout')|enable now str TypeError ERR_INVALID_ARG_TYPE | The "initialTime" argument must be of type number. Received type string ('abc')|enable now neg TypeError ERR_INVALID_ARG_VALUE | The argument 'time' -1. Received 'positive integer'|enable now NaN TypeError ERR_INVALID_ARG_VALUE | The argument 'now' epoch must be a positive integer received NaN. Received NaN|tick -1 TypeError ERR_INVALID_ARG_VALUE | The argument 'time' -1. Received 'positive integer'|setTime -1 TypeError ERR_INVALID_ARG_VALUE | The argument 'time' -1. Received 'positive integer'|setTime str TypeError ERR_INVALID_ARG_TYPE | The "time" argument must be of type number. Received type string ('x')|tick 1.5 ok 6.5|tick after reset Error ERR_INVALID_STATE | Invalid state: You should enable MockTimers first by calling the .enable function"#
    );
}

#[test]
fn mock_timers_handles_ref_unref_and_immediates() {
    assert_eq!(
        mock_timers_case(MOCK_TIMERS_HANDLES),
        r#"ref true true true|hasRef after ref true|imm hasRef true|imm 9|after 9|h fired 10|after 10|after 15"#
    );
}

#[test]
fn class_op_constructs_and_calls_dotted_nested_namespace_classes() {
    use crate::host::thaw_tjs_register;
    use std::ffi::CString;
    // `export declare namespace kdf { class OpenSSL }` and a depth-3 `deep.a.B`: class paths resolve through exports
    let bundle = r#"module.exports = (function(require){
var __thaw_bundle_factories = { "nestcls/index.js": function(module, exports, require) {
  function OpenSSL(pw) { this.pw = pw; }
  OpenSSL.prototype.derive = function (n) { return this.pw + n; };
  function B(v) { this.v = v; }
  B.prototype.get = function () { return this.v; };
  module.exports = { kdf: { OpenSSL: OpenSSL }, deep: { a: { B: B } } };
}, };
var __thaw_bundle_require_maps = { "nestcls/index.js": {}, };
var __thaw_bundle_entry_key = "nestcls/index.js";
})(globalThis.require);"#;
    let (name, source) = (
        CString::new("nestcls").unwrap(),
        CString::new(bundle).unwrap(),
    );
    assert_eq!(thaw_tjs_register(name.as_ptr(), source.as_ptr()), 1);
    let handle: i64 = class_call("$new$nestcls::kdf.OpenSSL$arity1", r#"["x"]"#, 0, true)
        .unwrap()
        .parse()
        .unwrap();
    assert_eq!(
        class_call(
            "$method$nestcls::kdf.OpenSSL$derive$overload0$arity1",
            "[3]",
            handle,
            false
        )
        .unwrap(),
        r#""x3""#
    );
    let handle: i64 = class_call("$new$nestcls::deep.a.B$arity1", "[7]", 0, true)
        .unwrap()
        .parse()
        .unwrap();
    assert_eq!(
        class_call(
            "$method$nestcls::deep.a.B$get$overload0$arity0",
            "[]",
            handle,
            false
        )
        .unwrap(),
        "7"
    );
    // a missing intermediate namespace is an error, as in Node (`undefined.X`)
    assert!(class_call("$new$nestcls::kdf.Missing.X$arity0", "[]", 0, false).is_err());
}

#[test]
fn graph_wire_origin_serials_name_the_decoded_root_container() {
    use crate::host::*;
    use std::ffi::CString;
    // `origins[i]` is node i's native serial; the root array decoded from node 0 reports serial 7,
    // a plain value reports 0, and an unknown handle reports 0 (retired-engine `__thaw_origin_serial`).
    let with_origin = CString::new(
        r#"{"root":{"r":0},"nodes":[{"a":[{"v":1}]}],"leases":[],"napiLeases":[],"origins":[7]}"#,
    )
    .unwrap();
    let handle = thaw_tjs_retain_graph_result(with_origin.as_ptr());
    assert!(handle.error.is_null());
    assert_eq!(thaw_tjs_origin_serial(handle.value), 7);
    let plain = CString::new(r#"{"root":{"v":3},"nodes":[],"leases":[],"napiLeases":[]}"#).unwrap();
    let handle = thaw_tjs_retain_graph_result(plain.as_ptr());
    assert_eq!(thaw_tjs_origin_serial(handle.value), 0);
    assert_eq!(thaw_tjs_origin_serial(u64::MAX), 0);
}

// ----- `arguments` in a class constructor is the constructor's own, not the enclosing function's
// (zod's ZodObject constructor is `super(...arguments)` inside a CommonJS factory whose `arguments[0]`
// is the `module` object) -----

#[test]
fn class_constructor_arguments_are_its_own() {
    assert_eq!(one("function outer(a, b) { class B { constructor(x) { this.x = x; } } class D extends B { constructor() { super(...arguments); this.n = arguments.length; } } var d = new D('in'); console.log(d.x, d.n); } outer('oa', 'ob');"), "in 1");
    assert_eq!(one("function outer(a) { class B { constructor(x) { this.x = x; } } class E extends B { constructor() { super(arguments[0]); } } console.log(new E('e1').x); } outer('oa');"), "e1");
    assert_eq!(
        one("new (class { constructor() { console.log(arguments[0]); } })('top');"),
        "top"
    );
}

#[cfg(unix)]
#[test]
fn an_os_signal_from_outside_reaches_a_process_listener() {
    let pid = std::process::id() as i32;
    std::thread::spawn(move || {
        // wait for the loop to hook the signal, then deliver it from outside
        while crate::eventloop::HOOKED_SIGNALS.load(std::sync::atomic::Ordering::Acquire)
            & (1 << libc::SIGUSR2)
            == 0
        {
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        unsafe { libc::kill(pid, libc::SIGUSR2) };
    });
    let mut it = Interp::new();
    it.run("process.on('SIGUSR2', (n, c) => console.log('got', n, c)); setTimeout(() => console.log('end'), 700);")
        .ok();
    it.run_event_loop().ok();
    let out = std::mem::take(&mut it.out);
    assert_eq!(out, ["got SIGUSR2 12", "end"]);
}

/// R6: a method name the registry's JS builtins define is served on thaw-js (`extra_known`); a Node method
/// name that no builtin defines is still a blocker. Excerpts from the graphql diagnostics and socket.io adapter.
#[test]
fn builtin_defined_method_names_are_known_to_the_scan() {
    use std::collections::HashSet;
    let graphql = r#"var dc = process.getBuiltinModule('node:diagnostics_channel');
exports.parseChannel = dc?.tracingChannel('graphql:parse');
function traceMixed(channel, contextInput, fn) {
    const context = contextInput;
    return channel.start.runStores(context, () => {
        let result;
        try { result = fn(); } catch (err) { context.error = err; channel.error.publish(context); throw err; }
        channel.end.publish(context);
        return result;
    });
}
exports.parse = (p, src) => exports.parseChannel.traceSync(() => src, { source: p });
exports.traceMixed = traceMixed;"#;
    // (a dynamic load, as the graphql fixture: unsubscribe's owner is diagnostics_channel, see the owner rule)
    let socket = r#"Adapter.prototype.del = function (id, room) {
    process.getBuiltinModule('node:diagnostics_channel');
    const websocket = this.nsp.sockets.get(id).conn.transport.socket;
    websocket.unsubscribe(room);
};"#;
    let dlopen = "process.dlopen(module, 'x.node');";
    // (v8 is loaded dynamically: `process` has no queryObjects on Node, so the call is no process method, see the owner rule)
    let heap = "exports.h = process.getBuiltinModule('node:v8').queryObjects();";
    let known: HashSet<String> = ["publish", "runStores", "traceSync", "unsubscribe"]
        .iter()
        .map(|s| s.to_string())
        .collect();
    let blockers = |src: &str, extra: &HashSet<String>| {
        let ctx = crate::scan::ScanContext {
            known_methods: extra,
            installed_packages: &HashSet::new(),
            served_peers: &HashSet::new(),
        };
        crate::scan::scan_bundle_in(&one_module_bundle(src, ""), &ctx)
            .ok()
            .unwrap()
            .blockers
            .into_keys()
            .collect::<Vec<_>>()
    };
    // without the builtin set they are refused, as before
    let without = blockers(graphql, &HashSet::new());
    assert!(
        without.contains(&"method:runStores".to_string()),
        "{without:?}"
    );
    assert!(
        without.contains(&"method:publish".to_string()),
        "{without:?}"
    );
    assert!(
        without.contains(&"method:traceSync".to_string()),
        "{without:?}"
    );
    assert!(blockers(socket, &HashSet::new()).contains(&"method:unsubscribe".to_string()));
    // with it they are not
    assert!(
        blockers(graphql, &known).is_empty(),
        "{:?}",
        blockers(graphql, &known)
    );
    assert!(blockers(socket, &known).is_empty());
    // a Node method that no builtin defines, and a process.dlopen call, stay blocked with the set
    assert_eq!(blockers(heap, &known), ["method:queryObjects"]);
    assert_eq!(blockers(dlopen, &known), ["method:dlopen"]);
}

/// Fresh scratch directory for the host-fs unit tests below.
#[cfg(unix)]
fn fs_unit_dir(name: &str) -> std::path::PathBuf {
    let dir = std::env::temp_dir().join(format!("thaw-js-fs-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

#[cfg(unix)]
#[test]
fn fs_mkdir_mode_is_applied_to_the_new_directory() {
    use std::os::unix::fs::MetadataExt;
    let made = fs_unit_dir("mkdir-mode").join("owner-only");
    let r = crate::sysio::host_fs("mkdir_mode", &made.to_string_lossy(), "448", false);
    assert!(r.starts_with("{\"ok\":true"), "{r}");
    // 0o700 under umask 022 keeps the owner bits (group/other bits are masked, not owner's)
    assert_eq!(std::fs::metadata(&made).unwrap().mode() & 0o777, 0o700);
}

#[cfg(unix)]
#[test]
fn fs_recursive_mkdir_reports_first_created_directory() {
    let dir = fs_unit_dir("mkdir-first");
    let deep = dir.join("a").join("one").join("two");
    let first = dir.join("a");
    let r = crate::sysio::host_fs("mkdir", &deep.to_string_lossy(), "", true);
    assert!(
        r.contains(&format!("\"created\":\"{}\"", first.display())),
        "{r}"
    );
    assert!(deep.is_dir());
    // nothing created on a second call
    assert_eq!(
        crate::sysio::host_fs("mkdir", &deep.to_string_lossy(), "", true),
        "{\"ok\":true,\"created\":null,\"createdHex\":null}"
    );
}

#[cfg(unix)]
#[test]
fn fs_chown_to_own_ids_succeeds_and_empty_owner_is_einval() {
    use std::os::unix::fs::MetadataExt;
    let dir = fs_unit_dir("chown");
    let file = dir.join("f.txt");
    std::fs::write(&file, b"x").unwrap();
    let link = dir.join("l.txt");
    std::os::unix::fs::symlink(&file, &link).unwrap();
    let meta = std::fs::metadata(&file).unwrap();
    let owner = format!("{},{}", meta.uid(), meta.gid());
    let (f, l) = (
        file.to_string_lossy().into_owned(),
        link.to_string_lossy().into_owned(),
    );
    assert_eq!(
        crate::sysio::host_fs("chown", &f, &owner, false),
        "{\"ok\":true}"
    );
    assert_eq!(
        crate::sysio::host_fs("lchown", &l, &owner, false),
        "{\"ok\":true}"
    );
    assert!(crate::sysio::host_fs("chown", &f, "", false).contains("\"code\":\"EINVAL\""));
    let opened = crate::sysio::host_fs("fd_open", &f, "r,438", false);
    let fd = serde_json::from_str::<serde_json::Value>(&opened).unwrap()["fd"]
        .as_u64()
        .unwrap()
        .to_string();
    assert_eq!(
        crate::sysio::host_fs("fd_chown", &fd, &owner, false),
        "{\"ok\":true}"
    );
    assert_eq!(
        crate::sysio::host_fs("fd_close", &fd, "", false),
        "{\"ok\":true}"
    );
}

// Use Strict Directive: a directive of the leading prologue whose raw text is exactly `use strict`.
// Expected values are Node 22 output (`new Function(body)()`). Top-level script prologues are not covered:
// `run_global` never makes the script scope strict.

/// Whether a plain call of a function whose body is `body` runs strict (`this` is `undefined`).
fn fn_body_strict(body: &str) -> String {
    one(&format!(
        "function f() {{ {body} return this === undefined; }} console.log(f());"
    ))
}

#[test]
fn use_strict_directive_first_in_body_is_strict() {
    assert_eq!(fn_body_strict("'use strict';"), "true");
    assert_eq!(fn_body_strict("\"use strict\";"), "true");
}

#[test]
fn use_strict_directive_after_other_directives_is_strict() {
    assert_eq!(fn_body_strict("'other'; 'use strict';"), "true");
    assert_eq!(fn_body_strict("\"other\"; \"use strict\";"), "true");
    assert_eq!(fn_body_strict("'a'; 'b'; 'use strict';"), "true");
    assert_eq!(fn_body_strict("/* c */ 'other'; 'use strict';"), "true");
}

#[test]
fn escaped_use_strict_is_not_a_use_strict_directive() {
    assert_eq!(fn_body_strict("'use\\x20strict';"), "false");
    assert_eq!(fn_body_strict("\"use\\x20strict\";"), "false");
    assert_eq!(fn_body_strict("\"use\\u0020strict\";"), "false");
    assert_eq!(fn_body_strict("'use \\\nstrict';"), "false");
}

#[test]
fn non_directive_before_use_strict_ends_the_prologue() {
    assert_eq!(fn_body_strict("1; 'use strict';"), "false");
    assert_eq!(fn_body_strict("'a' + 'b'; 'use strict';"), "false");
    assert_eq!(fn_body_strict("('use strict');"), "false");
}

/// Node: a top-level script's `this` is globalThis (`node -e "this === globalThis"` prints true).
#[test]
fn top_level_script_this_is_the_global_object() {
    let mut it = Interp::new();
    let result = it.run("this === globalThis").unwrap();
    assert!(matches!(result, Value::Bool(true)));
}

/// ToPropertyDescriptor (ECMA-262 6.2.6.5): a non-object descriptor, a non-callable get/set, and a mix of
/// accessor and data fields are TypeErrors on every define path (Object.defineProperty(ies)/create/Reflect).
#[test]
fn to_property_descriptor_validates_its_fields() {
    let src = r#"
      var out = [];
      function t(f) { try { f(); out.push('ok'); } catch (e) { out.push(e.constructor.name + ' ' + e.message.split('\n')[0]); } }
      t(function () { Object.defineProperty({}, 'x', true); });
      t(function () { Object.defineProperty({}, 'x', 1); });
      t(function () { Object.defineProperty({}, 'x', undefined); });
      t(function () { Object.defineProperty({}, 'x', 'a'); });
      t(function () { Object.defineProperty({}, 'x', 1n); });
      t(function () { Object.defineProperty({}, 'x', { get: 1 }); });
      t(function () { Object.defineProperty({}, 'x', { set: 'a' }); });
      t(function () { Object.defineProperty({}, 'x', { get: null }); });
      t(function () { Object.defineProperty({}, 'x', { get() {}, value: 1 }); });
      t(function () { Object.defineProperty({}, 'x', { set() {}, writable: true }); });
      t(function () { Reflect.defineProperty({}, 'x', 1); });
      t(function () { Object.defineProperties({}, { x: 1 }); });
      t(function () { Object.create(null, { x: 1 }); });
      t(function () { Object.defineProperty({}, 'x', { get: undefined }); });
      t(function () { Object.defineProperty({}, 'x', { get() {} }); });
      console.log(out.join('\n'));
    "#;
    // Node 22 output, identical across three runs.
    assert_eq!(
        run(src).join("\n"),
        [
            "TypeError Property description must be an object: true",
            "TypeError Property description must be an object: 1",
            "TypeError Property description must be an object: undefined",
            "TypeError Property description must be an object: a",
            "TypeError Property description must be an object: 1",
            "TypeError Getter must be a function: 1",
            "TypeError Setter must be a function: a",
            "TypeError Getter must be a function: null",
            "TypeError Invalid property descriptor. Cannot both specify accessors and a value or writable attribute, #<Object>",
            "TypeError Invalid property descriptor. Cannot both specify accessors and a value or writable attribute, #<Object>",
            "TypeError Property description must be an object: 1",
            "TypeError Property description must be an object: 1",
            "TypeError Property description must be an object: 1",
            "ok",
            "ok",
        ]
        .join("\n")
    );
}

/// Huge lengths, indices and bit counts are catchable errors, not allocation aborts or hangs. The expected
/// lines are Node 22's messages.
#[test]
fn huge_lengths_and_radix_are_range_errors_not_aborts() {
    let src = r#"
      var out = [];
      function t(name, f) { try { out.push(name + ' ok ' + String(f())); } catch (e) { out.push(name + ' ' + e.constructor.name + ' ' + e.message.split('\n')[0]); } }
      t('asIntN-big-in-range', function () { return BigInt.asIntN(9007199254740991, 1n); });
      t('asUintN-big-negative', function () { return BigInt.asUintN(9007199254740991, -1n); });
      t('asIntN-2^53', function () { return BigInt.asIntN(9007199254740992, 0n); });
      t('asIntN--1', function () { return BigInt.asIntN(-1, 0n); });
      t('asUintN-small', function () { return BigInt.asUintN(1000000000, 5n); });
      t('ta-object-len-2^53', function () { return new Int8Array({ length: Math.pow(2, 53) }).length; });
      t('ta-object-len-u8', function () { return new Uint8Array({ length: 2 ** 40 }).length; });
      t('radix-1', function () { return (1).toString(1); });
      t('radix-37', function () { return (1).toString(37); });
      t('radix-2.9', function () { return (5).toString(2.9); });
      t('new-Array--1', function () { return new Array(-1).length; });
      t('new-Array-1.5', function () { return new Array(1.5).length; });
      t('length-2^32', function () { var a = []; a.length = 4294967296; return a.length; });
      t('length-ceiling', function () { var a = []; a.length = 4294967295; return a.length; });
      t('index-ceiling', function () { var a = []; a[4294967294] = 1; return a.length; });
      t('map-2^32', function () { return Array.prototype.map.call({ length: 4294967296 }, function (x) { return x; }).length; });
      t('slice-2^32', function () { return Array.prototype.slice.call({ length: 4294967296 }).length; });
      t('concat-max-safe', function () { var o = { length: Number.MAX_SAFE_INTEGER }; o[Symbol.isConcatSpreadable] = true; return [1].concat(o).length; });
      t('radix-2', function () { return (5).toString(2); });
      t('bits-bigint-arg', function () { return BigInt.asIntN(0n, 0n); });
      t('bits-object-bigint', function () { return BigInt.asIntN(Object(0n), 0n); });
      t('bits-toPrimitive-bigint', function () { return BigInt.asUintN({ [Symbol.toPrimitive]: function () { return 0n; } }, 0n); });
      t('bits-valueOf-string', function () { return BigInt.asUintN({ valueOf: function () { return '3'; } }, 7n); });
      t('bits-symbol', function () { return BigInt.asIntN(Symbol(), 0n); });
      console.log(out.join('\n'));
    "#;
    // Node 22 messages, recorded over three runs. `length-ceiling` and `index-ceiling` are sparse arrays now
    // (`array_exotic_tests`), so they print `ok 4294967295` as Node does.
    assert_eq!(
        run(src).join("\n"),
        [
            "asIntN-big-in-range ok 1",
            "asUintN-big-negative RangeError Maximum BigInt size exceeded",
            "asIntN-2^53 RangeError Invalid value: not (convertible to) a safe integer",
            "asIntN--1 RangeError Invalid value: not (convertible to) a safe integer",
            "asUintN-small ok 5",
            "ta-object-len-2^53 RangeError Array buffer allocation failed",
            "ta-object-len-u8 RangeError Array buffer allocation failed",
            "radix-1 RangeError toString() radix argument must be between 2 and 36",
            "radix-37 RangeError toString() radix argument must be between 2 and 36",
            "radix-2.9 ok 101",
            "new-Array--1 RangeError Invalid array length",
            "new-Array-1.5 RangeError Invalid array length",
            "length-2^32 RangeError Invalid array length",
            "length-ceiling ok 4294967295",
            "index-ceiling ok 4294967295",
            "map-2^32 RangeError Invalid array length",
            "slice-2^32 RangeError Invalid array length",
            "concat-max-safe TypeError Invalid array length",
            "radix-2 ok 101",
            "bits-bigint-arg TypeError Cannot convert a BigInt value to a number",
            "bits-object-bigint TypeError Cannot convert a BigInt value to a number",
            "bits-toPrimitive-bigint TypeError Cannot convert a BigInt value to a number",
            "bits-valueOf-string ok 7",
            "bits-symbol TypeError Cannot convert a Symbol value to a number",
        ]
        .join("\n")
    );
}

/// The prelude's Error construction and `Object.getOwnPropertyDescriptors` keep working when the script has
/// replaced the global `Object` (they used to recurse until the stack overflowed).
#[test]
fn runtime_paths_do_not_read_a_replaced_global_object() {
    let src = r#"
      function fakeObject() { throw new Error('overridden'); }
      fakeObject.getOwnPropertyDescriptors = Object.getOwnPropertyDescriptors;
      fakeObject.keys = Object.keys;
      var g = this;
      g.Object = fakeObject;
      console.log(Object === fakeObject, Object.keys(Object.getOwnPropertyDescriptors('a')).length);
      try { Object.getOwnPropertyNames('a'); } catch (e) { console.log(e.constructor.name); }
    "#;
    // Node 22 runs the same script as a module, where `this` is not the global object. Under a script, as here,
    // the Object replacement is visible and the descriptor helper still works on the intrinsics.
    assert_eq!(run(src), vec!["true 2", "TypeError"]);
}

/// ToNumber of a Symbol is a TypeError everywhere a number is expected (Number(), unary and binary
/// operators, Math.*), not NaN. The expected lines are Node 22's.
#[test]
fn symbol_to_number_throws_type_error_not_nan() {
    let src = r#"
      var s = Symbol('x'), out = [];
      function t(name, f) { try { out.push(name + ' ok ' + String(f())); } catch (e) { out.push(name + ' ' + e.constructor.name); } }
      t('Number', function () { return Number(s); });
      t('+', function () { return +s; });
      t('-', function () { return -s; });
      t('~', function () { return ~s; });
      t('sub', function () { return s - 1; });
      t('mul', function () { return 2 * s; });
      t('lt', function () { return s < 1; });
      t('ushr', function () { return s >>> 0; });
      t('floor', function () { return Math.floor(s); });
      t('wrapper', function () { return Number({ valueOf: function () { return s; } }); });
      t('number-ok', function () { return Number('4') + Number(5n); });
      t('string-concat', function () { return s + ''; });
      console.log(out.join('|'));
    "#;
    assert_eq!(
        one(src),
        [
            "Number TypeError",
            "+ TypeError",
            "- TypeError",
            "~ TypeError",
            "sub TypeError",
            "mul TypeError",
            "lt TypeError",
            "ushr TypeError",
            "floor TypeError",
            "wrapper TypeError",
            "number-ok ok 9",
            "string-concat TypeError",
        ]
        .join("|")
    );
}

/// `thaw_tjs_dynamic_object_query` snapshots a Set-like handle's keys (size/has/keys protocol) and rejects
/// a value that breaks the protocol, as retired-engine `thaw_js_dynamic_object_query` does.
#[test]
fn set_like_snapshot_validates_the_protocol_and_lists_the_keys() {
    use crate::host::{set_like_snapshot_text, thaw_tjs_register};
    use std::ffi::CString;
    let bundle = r#"module.exports = (function(require){
var __thaw_bundle_factories = { "slk/index.js": function(module, exports, require) {
  exports.good = function () { return { size: 2, has: function () { return true; }, keys: function () { return ['a', 7][Symbol.iterator](); } }; };
  exports.bad = function () { return { size: -1, has: function () {}, keys: function () {} }; };
}, };
var __thaw_bundle_require_maps = { "slk/index.js": {}, };
var __thaw_bundle_entry_key = "slk/index.js";
})(globalThis.require);"#;
    let (name, source) = (CString::new("slk").unwrap(), CString::new(bundle).unwrap());
    assert_eq!(thaw_tjs_register(name.as_ptr(), source.as_ptr()), 1);
    let handle = |export: &str| {
        typed_call(&format!("\u{2}slk::{export}"), "[]")
            .unwrap()
            .parse::<u64>()
            .unwrap()
    };
    assert_eq!(
        set_like_snapshot_text(handle("good")),
        Ok(r#"{"7":true,"a":true}"#.to_string())
    );
    let error = set_like_snapshot_text(handle("bad")).unwrap_err();
    assert!(error.contains("Set-like object requires"), "{error}");
}

/// A typed call that throws an object leaves that exact object behind a handle for compiled code to rethrow
/// (`thaw_tjs_take_thrown_handle`); a call that succeeds or fails for another reason leaves none.
#[test]
fn a_failed_typed_call_hands_over_the_thrown_object() {
    use crate::host::{handle_value, thaw_tjs_register, thaw_tjs_take_thrown_handle};
    use std::ffi::CString;
    let bundle = r#"module.exports = (function(require){
var __thaw_bundle_factories = { "thr/index.js": function(module, exports, require) {
  var kept;
  exports.boom = function () { kept = new Error('teapot'); kept.status = 418; throw kept; };
  exports.same = function () { return kept.status; };
  exports.fine = function () { return 1; };
}, };
var __thaw_bundle_require_maps = { "thr/index.js": {}, };
var __thaw_bundle_entry_key = "thr/index.js";
})(globalThis.require);"#;
    let (name, source) = (CString::new("thr").unwrap(), CString::new(bundle).unwrap());
    assert_eq!(thaw_tjs_register(name.as_ptr(), source.as_ptr()), 1);
    assert!(typed_call("thr::boom", "[]").is_err());
    let id = thaw_tjs_take_thrown_handle();
    assert_ne!(id, 0);
    let Some(Value::Object(thrown)) = handle_value(id as u64) else {
        panic!("the thrown handle does not name an object");
    };
    let Ok(Value::Number(status)) = crate::host::with_package(crate::host::default_realm(), |p| {
        Ok::<_, crate::host::HostError>(
            p.interp
                .get(&Value::Object(thrown.clone()), "status")
                .unwrap_or(Value::Undefined),
        )
    }) else {
        panic!("status unreadable");
    };
    assert_eq!(status, 418.0);
    // taking it clears it; a success leaves none
    assert_eq!(thaw_tjs_take_thrown_handle(), 0);
    assert!(typed_call("thr::fine", "[]").is_ok());
    assert_eq!(thaw_tjs_take_thrown_handle(), 0);
}

/// finally on a fulfilled promise: the thenFinally/valueThunk promises are children of the then result. Expected: Node 22.23.1 trace (`node` on the same script).
#[test]
fn async_hooks_promise_finally() {
    let src = r#"var A = __thaw_async_hooks_exports; var L = function (s) { console.log(s); };
var t = new Map();

var n = function (id) { if (!t.has(id)) t.set(id, t.size + 1); return '#' + t.get(id); };
A.createHook({
  init: function (id, type, trig) { L('init ' + n(id) + ' ' + type + ' trig=' + n(trig)); },
  before: function (id) { L('before ' + n(id)); },
  after: function (id) { L('after ' + n(id)); },
  promiseResolve: function (id) { L('resolve ' + n(id)); },
}).enable();
Promise.resolve(1).finally(function () { L('f'); }).then(function () { L('cb'); });"#;
    assert_eq!(
        run_loop(src),
        "init #1 PROMISE trig=#2|resolve #1|init #3 PROMISE trig=#1|init #4 PROMISE trig=#3|before #3|f|init #5 PROMISE trig=#3|resolve #5|init #6 PROMISE trig=#5|after #3|before #6|resolve #6|after #6|before #3|init #7 PROMISE trig=#6|after #3|before #7|resolve #3|resolve #7|after #7|before #4|cb|resolve #4|after #4"
    );
}

/// finally on a rejected promise followed by catch. Expected: Node 22.23.1 trace (`node` on the same script).
#[test]
fn async_hooks_promise_finally_reject() {
    let src = r#"var A = __thaw_async_hooks_exports; var L = function (s) { console.log(s); };
var t = new Map();

var n = function (id) { if (!t.has(id)) t.set(id, t.size + 1); return '#' + t.get(id); };
A.createHook({
  init: function (id, type, trig) { L('init ' + n(id) + ' ' + type + ' trig=' + n(trig)); },
  before: function (id) { L('before ' + n(id)); },
  after: function (id) { L('after ' + n(id)); },
  promiseResolve: function (id) { L('resolve ' + n(id)); },
}).enable();
Promise.reject(1).finally(function () { L('f'); }).catch(function () { L('c'); });"#;
    assert_eq!(
        run_loop(src),
        "init #1 PROMISE trig=#2|resolve #1|init #3 PROMISE trig=#1|init #4 PROMISE trig=#3|before #3|f|init #5 PROMISE trig=#3|resolve #5|init #6 PROMISE trig=#5|after #3|before #6|resolve #6|after #6|before #3|init #7 PROMISE trig=#6|after #3|before #7|resolve #3|resolve #7|after #7|before #4|c|resolve #4|after #4"
    );
}

/// finally whose callback returns a promise. Expected: Node 22.23.1 trace (`node` on the same script).
#[test]
fn async_hooks_promise_finally_return() {
    let src = r#"var A = __thaw_async_hooks_exports; var L = function (s) { console.log(s); };
var t = new Map();

var n = function (id) { if (!t.has(id)) t.set(id, t.size + 1); return '#' + t.get(id); };
A.createHook({
  init: function (id, type, trig) { L('init ' + n(id) + ' ' + type + ' trig=' + n(trig)); },
  before: function (id) { L('before ' + n(id)); },
  after: function (id) { L('after ' + n(id)); },
  promiseResolve: function (id) { L('resolve ' + n(id)); },
}).enable();
Promise.resolve(1).finally(function () { return Promise.resolve(2); }).then(function () { L('cb'); });"#;
    assert_eq!(
        run_loop(src),
        "init #1 PROMISE trig=#2|resolve #1|init #3 PROMISE trig=#1|init #4 PROMISE trig=#3|before #3|init #5 PROMISE trig=#3|resolve #5|init #6 PROMISE trig=#5|after #3|before #6|resolve #6|after #6|before #3|init #7 PROMISE trig=#6|after #3|before #7|resolve #3|resolve #7|after #7|before #4|cb|resolve #4|after #4"
    );
}

/// race().finally(). Expected: Node 22.23.1 trace (`node` on the same script).
#[test]
fn async_hooks_promise_race_finally() {
    let src = r#"var A = __thaw_async_hooks_exports; var L = function (s) { console.log(s); };
var t = new Map();

var n = function (id) { if (!t.has(id)) t.set(id, t.size + 1); return '#' + t.get(id); };
A.createHook({
  init: function (id, type, trig) { L('init ' + n(id) + ' ' + type + ' trig=' + n(trig)); },
  before: function (id) { L('before ' + n(id)); },
  after: function (id) { L('after ' + n(id)); },
  promiseResolve: function (id) { L('resolve ' + n(id)); },
}).enable();
Promise.race([1, 2]).finally(function () { L('f'); });"#;
    assert_eq!(
        run_loop(src),
        "init #1 PROMISE trig=#2|init #3 PROMISE trig=#2|resolve #3|init #4 PROMISE trig=#3|init #5 PROMISE trig=#2|resolve #5|init #6 PROMISE trig=#5|init #7 PROMISE trig=#1|before #4|resolve #1|resolve #4|after #4|before #6|resolve #6|after #6|before #7|f|init #8 PROMISE trig=#7|resolve #8|init #9 PROMISE trig=#8|after #7|before #9|resolve #9|after #9|before #7|init #10 PROMISE trig=#9|after #7|before #10|resolve #7|resolve #10|after #10"
    );
}

/// any and all each with one element. Expected: Node 22.23.1 trace (`node` on the same script).
#[test]
fn async_hooks_promise_any_all() {
    let src = r#"var A = __thaw_async_hooks_exports; var L = function (s) { console.log(s); };
var t = new Map();

var n = function (id) { if (!t.has(id)) t.set(id, t.size + 1); return '#' + t.get(id); };
A.createHook({
  init: function (id, type, trig) { L('init ' + n(id) + ' ' + type + ' trig=' + n(trig)); },
  before: function (id) { L('before ' + n(id)); },
  after: function (id) { L('after ' + n(id)); },
  promiseResolve: function (id) { L('resolve ' + n(id)); },
}).enable();
Promise.any([4]).then(function () { L('y'); }); Promise.all([5]).then(function () { L('z'); });"#;
    assert_eq!(
        run_loop(src),
        "init #1 PROMISE trig=#2|init #3 PROMISE trig=#2|resolve #3|init #4 PROMISE trig=#3|init #5 PROMISE trig=#1|init #6 PROMISE trig=#2|init #7 PROMISE trig=#2|resolve #7|init #8 PROMISE trig=#7|init #9 PROMISE trig=#6|before #4|resolve #1|resolve #4|after #4|before #8|resolve #6|resolve #8|after #8|before #5|y|resolve #5|after #5|before #9|z|resolve #9|after #9"
    );
}

/// A `globalThis.__x` slot a package defines for itself is no blocker (Node reads it as undefined too), while an
/// unknown `globalThis.__thaw_*` host member still is. (`__thaw_gc` is a provided host global since the N-API
/// finalizer work; `scan_accepts_thaw_gc_and_still_blocks_unknown_host_globals` pins that.)
#[test]
fn scan_tolerates_package_own_underscore_globals_but_not_host_internals() {
    let scan =
        |src: &str| crate::scan::scan_bundle(&crate::scan::script_as_bundle(src)).expect("scans");
    let report = scan("module.exports.run = () => globalThis.__identityOriginal;");
    assert!(report.is_clean(), "blockers: {:?}", report.blockers);
    let report = scan("module.exports.run = () => globalThis.__thaw_no_such_host_member;");
    assert!(
        report
            .blockers
            .contains_key("builtin:globalThis.__thaw_no_such_host_member"),
        "blockers: {:?}",
        report.blockers
    );
}

#[test]
fn load_script_sees_the_live_handle_reference_counts() {
    use crate::host::{thaw_tjs_load_script, thaw_tjs_release_handle};
    use std::ffi::CString;
    let run = |src: &str| {
        let src = CString::new(src).unwrap();
        thaw_tjs_load_script(src.as_ptr())
    };
    assert_eq!(run("if (typeof globalThis.__thaw_value_handle_refs !== 'object') throw new Error('type ' + typeof globalThis.__thaw_value_handle_refs);"), 1);
    // read at load time, as the compiled lease-accounting scripts do, and again from a later call
    assert_eq!(
        run("globalThis.refsAtLoad = __thaw_value_handle_refs.reduce((a, b) => a + b, 0); globalThis.refsNow = () => __thaw_value_handle_refs.reduce((a, b) => a + b, 0);"),
        1
    );
    assert_eq!(run("globalThis.held = {};"), 1);
    let name = CString::new("held").unwrap();
    let handle = crate::host::thaw_tjs_get_global(name.as_ptr());
    assert!(handle > 0);
    assert_eq!(
        run("if (refsNow() !== 1) throw new Error('refs ' + refsNow());"),
        1
    );
    thaw_tjs_release_handle(handle);
    assert_eq!(
        run("if (refsNow() !== 0) throw new Error('refs ' + refsNow());"),
        1
    );
}

#[test]
fn typed_call_without_a_package_prefix_calls_a_default_realm_global() {
    use crate::host::thaw_tjs_load_script;
    use std::ffi::CString;
    let src =
        CString::new("globalThis.addTwo = (a, b) => a + b; globalThis.ns = { inc: (a) => a + 1 };")
            .unwrap();
    assert_eq!(thaw_tjs_load_script(src.as_ptr()), 1);
    assert_eq!(typed_call("addTwo", "[1,2]").unwrap(), "3");
    assert_eq!(typed_call("ns.inc", "[4]").unwrap(), "5");
    assert!(typed_call("missingFn", "[]")
        .unwrap_err()
        .contains("missingFn"));
}

/// `Object.keys/values/entries/assign/hasOwn/getOwnProperty*`, `hasOwnProperty`/`propertyIsEnumerable`/`valueOf`/`isPrototypeOf`
/// `.call(nullish)`, `delete nullish.x` and `'x' in nullish` throw the spec's TypeError (expected text recorded from node 22).
#[test]
fn nullish_receivers_throw_for_object_introspection() {
    let expected = "keys(null): threw TypeError Cannot convert undefined or null to object|values(null): threw TypeError Cannot convert undefined or null to object|entries(null): threw TypeError Cannot convert undefined or null to object|hasOwn(null): threw TypeError Cannot convert undefined or null to object|gopn(null): threw TypeError Cannot convert undefined or null to object|gops(null): threw TypeError Cannot convert undefined or null to object|gopd(null): threw TypeError Cannot convert undefined or null to object|gopds(null): threw TypeError Cannot convert undefined or null to object|assignSrc(null): {}|assignTarget(null): threw TypeError Cannot convert undefined or null to object|ppe(null): threw TypeError Cannot convert undefined or null to object|hop(null): threw TypeError Cannot convert undefined or null to object|valueOf(null): threw TypeError Cannot convert undefined or null to object|isProtoOf(null): threw TypeError Cannot convert undefined or null to object|isProtoOfPrimitive(null): false|inOp(null): threw TypeError Cannot use 'in' operator to search for 'x' in null|del(null): threw TypeError Cannot convert undefined or null to object|spread(null): {}|keys(undefined): threw TypeError Cannot convert undefined or null to object|values(undefined): threw TypeError Cannot convert undefined or null to object|entries(undefined): threw TypeError Cannot convert undefined or null to object|hasOwn(undefined): threw TypeError Cannot convert undefined or null to object|gopn(undefined): threw TypeError Cannot convert undefined or null to object|gops(undefined): threw TypeError Cannot convert undefined or null to object|gopd(undefined): threw TypeError Cannot convert undefined or null to object|gopds(undefined): threw TypeError Cannot convert undefined or null to object|assignSrc(undefined): {}|assignTarget(undefined): threw TypeError Cannot convert undefined or null to object|ppe(undefined): threw TypeError Cannot convert undefined or null to object|hop(undefined): threw TypeError Cannot convert undefined or null to object|valueOf(undefined): threw TypeError Cannot convert undefined or null to object|isProtoOf(undefined): threw TypeError Cannot convert undefined or null to object|isProtoOfPrimitive(undefined): false|inOp(undefined): threw TypeError Cannot use 'in' operator to search for 'x' in undefined|del(undefined): threw TypeError Cannot convert undefined or null to object|spread(undefined): {}";
    assert_eq!(
        one_sloppy(
            r####"const out=[];
const cases = {
 keys:v=>Object.keys(v), values:v=>Object.values(v), entries:v=>Object.entries(v), hasOwn:v=>Object.hasOwn(v,'x'),
 gopn:v=>Object.getOwnPropertyNames(v), gops:v=>Object.getOwnPropertySymbols(v), gopd:v=>Object.getOwnPropertyDescriptor(v,'x'),
 gopds:v=>Object.getOwnPropertyDescriptors(v), assignSrc:v=>Object.assign({}, v), assignTarget:v=>Object.assign(v),
 ppe:v=>Object.prototype.propertyIsEnumerable.call(v,'x'), hop:v=>Object.prototype.hasOwnProperty.call(v,'x'),
 valueOf:v=>Object.prototype.valueOf.call(v), isProtoOf:v=>Object.prototype.isPrototypeOf.call(v,{}),
 isProtoOfPrimitive:v=>Object.prototype.isPrototypeOf.call(v,1), inOp:v=>'x' in v, del:v=>delete v.x, spread:v=>({...v}),
};
for (const v of [null, undefined]) for (const [n,f] of Object.entries(cases)) { let r; try { r=JSON.stringify(f(v)) } catch(e){ r='threw '+e.constructor.name+' '+e.message } out.push(n+'('+v+'): '+r); }
console.log(out.join('|'));"####
        ),
        expected
    );
}

#[test]
fn instanceof_follows_instanceof_operator_and_ordinary_has_instance() {
    let src = r#"
        function t(f) { try { return String(f()); } catch (e) { return e.constructor.name + ': ' + e.message; } }
        function F() {}
        const B = F.bind(null);
        const P = new Proxy(F, {});
        const out = [
            t(() => 1 instanceof null), t(() => 1 instanceof 3), t(() => 1 instanceof {}),
            t(() => ({}) instanceof (() => {})), t(() => 1 instanceof (() => {})),
            t(() => 1 instanceof { [Symbol.hasInstance]: 1 }).slice(0, 9),
            t(() => 1 instanceof { [Symbol.hasInstance]: null }),
            t(() => 1 instanceof { [Symbol.hasInstance]() { return 'x'; } }),
            t(() => new F() instanceof B), t(() => new F() instanceof P),
            t(() => ({}) instanceof new Proxy({}, {})),
            t(() => ({}) instanceof Proxy),
        ];
        console.log(out.join('|'));
    "#;
    assert_eq!(
        one(src),
        "TypeError: Right-hand side of 'instanceof' is not an object|TypeError: Right-hand side of 'instanceof' is not an object|TypeError: Right-hand side of 'instanceof' is not callable|TypeError: Function has non-object prototype 'undefined' in instanceof check|false|TypeError|TypeError: Right-hand side of 'instanceof' is not callable|true|true|true|TypeError: Right-hand side of 'instanceof' is not callable|TypeError: Function has non-object prototype 'undefined' in instanceof check"
    );
}

/// A framed native error whose message holds a NUL crosses the callback result string intact
/// (the arena string keeps its length; a C-string read would stop at the NUL).
#[test]
fn callback_error_text_keeps_an_embedded_nul() {
    let frame =
        thaw_arena::error_wire::encode_tagged(b"TypeError", b"before\0after", None).unwrap();
    let mut text = vec![2u8];
    text.extend_from_slice(&frame);
    let pointer = thaw_arena::owned_string(&text);
    let message = crate::host::with_package(crate::host::default_realm(), |p| {
        let Err(Ctl::Throw(error)) = crate::host::take_callback_result(&mut p.interp, pointer)
        else {
            panic!("expected a throw");
        };
        let message = p.interp.get(&error, "message").unwrap();
        Ok(p.interp.to_str(&message).to_string())
    })
    .unwrap_or_else(|_| panic!("the default realm is unavailable"));
    assert_eq!(message, "before\0after");
}

const HOLES: &str = r#"module.exports = (function(require){
var __thaw_bundle_factories = {
"hl/index.js": function(module, exports, require) {
  exports.probe = function (values) { return [Object.hasOwn(values, 0), values[0] === undefined, values.length].join(','); };
},
};
var __thaw_bundle_require_maps = { "hl/index.js": {}, };
var __thaw_bundle_entry_key = "hl/index.js";
})(globalThis.require);"#;

/// A native array hole crosses the typed ABI as `{"__thaw_tjs_hole__":1}` and stays a hole.
#[test]
fn array_holes_cross_the_typed_abi_as_wire_nodes() {
    use std::ffi::CString;
    let bundle = CString::new(HOLES).unwrap();
    assert_eq!(
        crate::host::thaw_tjs_register(c"hl".as_ptr(), bundle.as_ptr()),
        1
    );
    assert_eq!(
        typed_call("hl::probe", r#"[[{"__thaw_tjs_hole__":1},5]]"#).unwrap(),
        "\"false,true,2\""
    );
    assert_eq!(
        typed_call("hl::probe", r#"[[null,5]]"#).unwrap(),
        "\"true,false,2\""
    );
}

#[test]
fn date_constructor_converts_a_single_value_like_the_spec() {
    // a Date reads its time value without calling `getTime`; any other object goes through ToPrimitive
    let src = r#"
        const D = Date;
        const live = new D(1704067200500);
        D.prototype.getTime = () => { throw new Error('getTime changed'); };
        const t = (f) => { try { return String(f()); } catch (e) { return e.constructor.name; } };
        console.log([
          t(() => Number(D.prototype.valueOf.call(new D(live)))),
          t(() => Number(D.prototype.valueOf.call(new D({ [Symbol.toPrimitive](hint) { return hint === 'default' ? '2024-01-01T00:00:00.000Z' : 0; } })))),
          t(() => new D({ valueOf() { return 5; } }).valueOf()),
          t(() => new D({ [Symbol.toPrimitive]() { throw new RangeError('hook'); } })),
          t(() => new D(1n)),
          t(() => new D(Symbol('d'))),
          t(() => new D(true).valueOf()),
        ].join('|'));
    "#;
    assert_eq!(
        one(src),
        "1704067200500|1704067200000|5|RangeError|TypeError|TypeError|1"
    );
}

/// An object literal's `__proto__: v` (identifier or string key) sets the prototype for an object or null and is
/// otherwise ignored; computed and shorthand `__proto__` stay own keys. highlight.js's `MODES` relies on it.
#[test]
fn object_literal_proto_key_sets_the_prototype() {
    let expected = r#""a"|["a"]|true|false|"b,inh"|["b"]|1|true|["__proto__"]|["__proto__"]|["c"]|true|["d"]|true|["__proto__"]|true"#;
    assert_eq!(
        one_sloppy(
            r####"const o = { __proto__: null, a: 1 };
const p = { __proto__: { inh: 1 }, b: 2 };
const q = { ['__proto__']: 5 }; const k = '__proto__'; const r = { [k]: 6 };
const s = { __proto__: 7, c: 1 };
const t = { "__proto__": null, d: 1 };
const u = { __proto__ };  var __proto__ = 3;
const keys = x => { const a=[]; for (const key in x) a.push(key); return a.join(); };
console.log([keys(o), Object.keys(o), Object.getPrototypeOf(o) === null, '__proto__' in o,
 keys(p), Object.keys(p), p.inh, Object.getPrototypeOf(q) === Object.prototype, Object.keys(q), Object.keys(r),
 Object.keys(s), Object.getPrototypeOf(s) === Object.prototype, Object.keys(t), Object.getPrototypeOf(t) === null, Object.keys(u), Object.getPrototypeOf(u)===Object.prototype].map(x=>JSON.stringify(x)).join('|'));
"####
        ),
        expected
    );
}

#[test]
fn a_json_stringify_property_list_reads_a_proxy_through_its_get_trap() {
    // node 22: {"a":1} {"a":1,"z":0}
    assert_eq!(
        one("console.log(JSON.stringify(new Proxy({}, { get: (t, k) => k === 'a' ? 1 : undefined }), ['a', 'b']), JSON.stringify(new Proxy({ z: 0 }, { get: (t, k) => k === 'a' ? 1 : t[k] }), ['a', 'z']))"),
        "{\"a\":1} {\"a\":1,\"z\":0}"
    );
}

#[test]
fn array_natives_in_place_keep_snapshot_and_hole_semantics() {
    // fromIndex.valueOf mutating the array: the length is read first, the elements after the conversion (Node: -1 0)
    assert_eq!(
        one("var a=[1,2,3]; var r=a.indexOf(3,{valueOf(){a.length=0;return 0}}); console.log(r,a.length)"),
        "-1 0"
    );
    assert_eq!(
        one("var a=[1,2,3]; var s=a.slice({valueOf(){a.length=0;return 1}}); console.log(s.join(),a.length)"),
        "2,3 0"
    );
    // holes: indexOf never matches one, includes sees undefined, slice keeps the hole
    assert_eq!(
        one("var a=[1,,3]; var s=a.slice(0,3); console.log(a.indexOf(undefined),a.includes(undefined),1 in s,s.length,a.lastIndexOf(3),a.indexOf(3,-1),[NaN].includes(NaN),[NaN].indexOf(NaN))"),
        "-1 true false 3 2 2 true -1"
    );
    assert_eq!(
        one("var a=[1,2,3,4]; console.log(a.slice(-2).join(),a.slice(1,-1).join(),a.slice(9).length,a.lastIndexOf(1,-4),a.lastIndexOf(4,-1),a.includes(4,-1),a.includes(1,-1))"),
        "3,4 2,3 0 0 3 true false"
    );
    assert_eq!(
        one("var a=[1,2]; var b=a.concat([3,,5],[6]); console.log(b.length,3 in b,b.join())"),
        "6 false 1,2,3,,5,6"
    );
}

#[test]
fn writing_existing_property_respects_order_readonly_and_setters() {
    assert_eq!(
        one("var o={}; for(var i=0;i<40;i++) o['k'+i]=i; o.k7=70; o.k0=-1; console.log(Object.keys(o).slice(0,3).join(),o.k7,o.k0,Object.keys(o).length)"),
        "k0,k1,k2 70 -1 40"
    );
    assert_eq!(
        one("'use strict'; var o={}; for(var i=0;i<40;i++) o['k'+i]=i; Object.defineProperty(o,'k20',{writable:false}); var e; try{o.k20=1}catch(x){e=x.constructor.name} console.log(e,o.k20)"),
        "TypeError 20"
    );
    assert_eq!(
        one("var log=[]; var p={set x(v){log.push(v)}}; var o=Object.create(p); for(var i=0;i<40;i++) o['k'+i]=i; o.x=5; var q=Object.create(Object.defineProperty({},'y',{value:1,writable:false})); for(var i=0;i<40;i++) q['k'+i]=i; q.y=2; console.log(log.join(),Object.keys(o).includes('x'),q.y,Object.keys(q).includes('y'))"),
        "5 false 1 false"
    );
    assert_eq!(
        one("var o=Object.freeze({a:1}); o.a=2; console.log(o.a)"),
        "1"
    );
}

// Promise.resolve / reject honour their receiver (NewPromiseCapability); same output as Node.
#[test]
fn promise_resolve_reject_use_receiver_capability() {
    let src = "let n=0,t={};function P(e){n++;return new Promise((_,rj)=>e(()=>{throw t},rj))}\
        try{Promise.resolve.call(P,1)}catch(e){console.log('threw',e===t,n)}\
        try{Promise.resolve.call(1)}catch(e){console.log(e instanceof TypeError)}\
        const p=Promise.resolve(1);console.log(Promise.resolve(p)===p)";
    assert_eq!(run_main_lines(src), "threw true 1|true|true");
}

// a Promise subclass's executor resolves the object `new X` returns, also when it resolves later
#[test]
fn promise_subclass_executor_resolves_the_instance() {
    let src = "class M extends Promise {}\
        let r; const p = new M(f => { r = f }); p.then(v => console.log('then', v, p instanceof M)); r(7);";
    assert_eq!(run_main_lines(src), "then 7 true");
}

// Date setters / constructor / UTC / parse propagate ToNumber/ToString errors (same output as Node)
#[test]
fn date_conversions_propagate_abrupt_completions() {
    let src = "const th={valueOf(){throw new RangeError('x')}};const d=new Date(0);\
        for (const f of [()=>d.setDate(th),()=>d.setHours(1,th),()=>d.setTime(th),()=>d.setUTCFullYear(Symbol()),\
        ()=>new Date(2000,th),()=>Date.UTC(1,th),()=>Date.parse(Symbol())]) {\
        try{f();console.log('no')}catch(e){console.log(e.name)} }\
        console.log(d.getTime())";
    assert_eq!(
        run_main_lines(src),
        "RangeError|RangeError|RangeError|TypeError|RangeError|RangeError|TypeError|0"
    );
}

/// GlobalDeclarationInstantiation early errors across scripts (ES2024 16.1.7): redeclarations throw a
/// SyntaxError, undefinable globals a TypeError, and a failing script declares nothing.
#[test]
fn global_declaration_instantiation_early_errors() {
    let src = r#"
      var out = [];
      function t(s) { try { __thaw_eval_script(s); out.push('ok'); } catch (e) { out.push(e.constructor.name); } }
      t('let a;'); t('let a;');
      t('var v;'); t('let v;');
      t('let w;'); t('var x1; var w;');
      t('"use strict"; let s;'); t('var x2; let s;');
      Object.defineProperty(globalThis, 'nc', { value: 1, configurable: false });
      t('let nc;');
      t('let undefined;');
      Object.defineProperty(globalThis, 'acc', { get() {}, enumerable: true, configurable: false });
      t('var x3; function acc() {}');
      t('var x4; var acc;');
      Object.preventExtensions(globalThis);
      t('var brandNew;');
      out.push(typeof x1 + typeof x2 + typeof x3 + typeof x4);
      out.join(',')
    "#;
    let mut it = Interp::new();
    it.install_eval_script();
    let r = it.run(src).unwrap();
    assert_eq!(
        &*it.to_str(&r),
        "ok,SyntaxError,ok,SyntaxError,ok,SyntaxError,ok,SyntaxError,SyntaxError,SyntaxError,TypeError,ok,TypeError,undefinedundefinedundefinedundefined"
    );
}

#[test]
fn assignment_references_follow_the_spec_order() {
    // compound: ToPropertyKey runs before the right-hand side; plain `=`: after it
    assert_eq!(
        one(
            "var log=[]; var k={toString(){log.push('key');return 'a'}}; var o={a:1}; \
             o[k] += (log.push('rhs'),1); o[k] = (log.push('rhs2'),2); console.log(log.join())"
        ),
        "key,rhs,rhs2,key"
    );
    // a `with` reference survives the binding vanishing while the right-hand side runs
    assert_eq!(
        run_main_lines(
            "var x=0; var s={get x(){delete this.x;return 2}}; with(s){x*=3}; console.log(s.x,x)"
        ),
        "6 0"
    );
    // a parenthesised target is not a named evaluation
    assert_eq!(
        one("var f; (f) = function(){}; console.log(f.name === '')"),
        "true"
    );
}

#[test]
fn object_literal_methods_reach_super() {
    assert_eq!(
        one("var o={__proto__:{y:1},m(){return super.y},get g(){return super.y},set s(v){super.z=v}}; \
             o.s=7; console.log(o.m(),o.g,o.z)"),
        "1 1 7"
    );
}

#[test]
fn array_destructuring_closes_a_user_iterator() {
    assert_eq!(
        one("var n=0; var it={[Symbol.iterator](){return {next(){return {done:false,value:1}},return(){n++;return null}}}}; \
             try{ var a; [a]=it }catch(e){console.log(e.constructor===TypeError)}; console.log(n)"),
        "true|1"
    );
    assert_eq!(
        one("var n=0; var it={[Symbol.iterator](){return {next(){return {done:true}},return(){n++;return {}}}}}; \
             try{ [{}[(()=>{throw 1})()]]=it }catch(e){}; console.log(n)"),
        "1"
    );
}

#[test]
fn for_of_over_a_typed_array_sees_stores() {
    assert_eq!(
        one("var a=new Int8Array([1,2,3]); var s=[]; for (var x of a){ s.push(x); a[1]=9 } console.log(s.join())"),
        "1,9,3"
    );
}

#[test]
fn lexical_bindings_are_in_their_tdz_until_declared() {
    assert_eq!(
        one("var r=[]; try{ x=1 }catch(e){r.push(e.name)}; try{ [x]=[1] }catch(e){r.push(e.name)}; \
             try{ typeof x }catch(e){r.push(e.name)}; { try{ y }catch(e){r.push(e.name)} let y=2 } \
             try{ for (let z of [z]) ; }catch(e){r.push(e.name)}; let x; console.log(r.join())"),
        "ReferenceError,ReferenceError,ReferenceError,ReferenceError,ReferenceError"
    );
    assert_eq!(
        one("function f(){ return g() } let v=1; function g(){ return v } console.log(f())"),
        "1"
    );
}

#[test]
fn require_of_node_crypto_loads_the_lazy_js_half() {
    use crate::host::thaw_tjs_register;
    use std::ffi::CString;
    // a package that requires `node:crypto` reaches host.rs's builtin-module read, which must trigger the lazy load
    let bundle = r#"module.exports = (function(require){
var __thaw_bundle_factories = { "rq/index.js": function(module, exports, require) {
  exports.h = require("node:crypto").createHash("sha1").update("abc").digest("hex");
}, };
var __thaw_bundle_require_maps = { "rq/index.js": {}, };
var __thaw_bundle_entry_key = "rq/index.js";
})(globalThis.require);"#;
    let (name, source) = (CString::new("rq").unwrap(), CString::new(bundle).unwrap());
    assert_eq!(thaw_tjs_register(name.as_ptr(), source.as_ptr()), 1);
    let h = class_call("$value$rq::h$arity0", "[]", 0, false).unwrap();
    assert_eq!(h, "\"a9993e364706816aba3e25717850c26c9cd0d89d\"");
}

#[test]
fn objects_with_a_boxed_kind_still_round_trip() {
    // Map and Set (`Kind::Map`/`Kind::Set`): entries, order, deletion, iteration, `instanceof`, clones of the set
    assert_eq!(
        one("var m = new Map([[1, 'a'], ['k', { z: 1 }]]); m.set(NaN, 'n'); m.delete(1); var s = new Set([3, 1, 3, 2]); s.add(1); s.delete(2); \
             console.log(m.size, [...m.keys()].map(String).join(), m.get('k').z, m.get(NaN), m instanceof Map, \
             s.size, [...s].join(), s instanceof Set, new Set(s).size, JSON.stringify([...m.entries()]))"),
        "2 k,NaN 1 n true 2 3,1 true 2 [[\"k\",{\"z\":1}],[null,\"n\"]]"
    );
    // typed arrays (`Kind::Typed`): element kinds, views over one buffer, set/subarray, length of a view
    assert_eq!(
        one("var b = new ArrayBuffer(8); var u8 = new Uint8Array(b); var f32 = new Float32Array(b, 4, 1); u8.set([1, 2, 3, 255]); f32[0] = 1.5; \
             var sub = u8.subarray(1, 3); sub[0] = 9; console.log(u8.join(), f32[0], sub.length, sub.byteOffset, u8.buffer === b, \
             Object.prototype.toString.call(u8), new Int16Array([1, -2]).join(), ArrayBuffer.isView(f32))"),
        "1,9,3,255,0,0,192,63 1.5 2 1 true [object Uint8Array] 1,-2 true"
    );
    // a mapped `arguments` object (`Kind::ArgMap`): indices alias the parameters while mapped
    assert_eq!(
        one("function f(a, b) { arguments[0] = 'x'; b = 'y'; return [a, arguments[1], arguments.length].join(); } console.log(f(1, 2, 3))"),
        "x,y,3"
    );
}

#[test]
fn integer_remainder_matches_fmod() {
    let vals = [
        0.0,
        -0.0,
        1.0,
        -1.0,
        2.0,
        -2.0,
        5.0,
        -5.0,
        7.0,
        18.0,
        1000.0,
        4294967296.0,
        -4294967296.0,
        9007199254740991.0,
        -9007199254740991.0,
        9007199254740992.0,
        1e300,
        0.5,
        -0.5,
        2.5,
        f64::NAN,
        f64::INFINITY,
        f64::NEG_INFINITY,
        9.3e18,
    ];
    for &x in &vals {
        for &y in &vals {
            let (a, b) = (js_rem(x, y), x % y);
            assert!(
                a.to_bits() == b.to_bits() || (a.is_nan() && b.is_nan()),
                "{x} % {y}: {a} vs {b}"
            );
        }
    }
}

/// Output of `src` as the main script with the compiled tier on or off.
fn main_with(src: &str, on: bool) -> String {
    let mode = if on {
        compile::CompileMode::On
    } else {
        compile::CompileMode::Off
    };
    let mut it = Interp::with_compile_mode(mode);
    let r = it.run_main(src);
    let mut out = it.out.join("|");
    if let Err(Ctl::Throw(v)) = r {
        out.push_str(&format!("|Uncaught {}", it.to_str(&v)));
    }
    out
}

#[test]
fn top_level_loops_run_compiled_with_the_same_results() {
    let cases = [
        "let s = 0; for (let i = 0; i < 100; i++) { s += i; } console.log(s);",
        "var g = 0; let k = 1; for (let i = 0; i < 10; i++) { g += i; k *= 2; } console.log(g, k, globalThis.g, 'k' in globalThis);",
        "let i = 0, t = ''; while (i < 5) { t += i; i++; if (i == 3) continue; } console.log(t);",
        "let n = 0; do { n++; } while (n < 7); console.log(n);",
        "const c = 1; try { for (let i = 0; i < 3; i++) { c = i; } } catch (e) { console.log(e.name, e.message); }",
        "try { for (let i = 0; i < 3; i++) { y += i; } } catch (e) { console.log(e.name, e.message); } let y = 1;",
        "try { for (let i = 0; i < 3; i++) { undeclared = i; } } finally { console.log(undeclared); }",
        "'use strict'; try { for (let i = 0; i < 3; i++) { undeclared2 = i; } } catch (e) { console.log(e.name, e.message); }",
        "var fs = []; for (let i = 0; i < 3; i++) { fs.push(() => i); } console.log(fs.map(f => f()).join());",
        "var v = 0; for (var j = 0; j < 3; j++) { v += j; } console.log(v, j);",
        "let a = 0; outer: for (let i = 0; i < 4; i++) { for (let j = 0; j < 4; j++) { if (j == 2) continue outer; if (i == 3) break outer; a += 1; } } console.log(a);",
        "let s = 'x'; for (let i = 0; i < 3; i++) { s += s; } console.log(s.length, this === globalThis);",
        "function f() { return 2; } let r = 0; for (let i = 0; i < 4; i++) { r += f() * i; } console.log(r);",
        "Object.defineProperty(globalThis, 'ro', { value: 1, writable: false }); for (let i = 0; i < 2; i++) { ro = i; } console.log(ro);",
        "let q = 0; for (let i = 0; i < 3; i++) { throw new Error('boom' + i); }",
    ];
    for src in cases {
        assert_eq!(main_with(src, true), main_with(src, false), "{src}");
    }
}

#[test]
fn element_access_on_free_names_matches_the_interpreter() {
    let cases = [
        "const a = [1, 2, 3]; function f(i) { return a[i] + a[i + 1]; } let s = 0; for (let i = 0; i < 2; i++) s += f(i); console.log(s);",
        "const t = new Uint8Array(4); function g() { for (let i = 0; i < 6; i++) { t[i] = i * 100; t[i] += 1; t[i]++; } return t.join(); } console.log(g());",
        "var o = { 1: 'x' }; function h(k) { return o[k] + o[k + 1]; } console.log(h(1));",
        "function h() { return z[0]; } try { h(); } catch (e) { console.log(e.name, e.message); } let z = [5];",
        "function h() { return missing[0]; } try { h(); } catch (e) { console.log(e.name, e.message); }",
        "var log = []; Object.defineProperty(globalThis, 'k', { get() { log.push('k'); return 0; } }); Object.defineProperty(globalThis, 'b', { get() { log.push('b'); return [7]; } }); function r() { return b[k]; } console.log(r(), log.join());",
        "const fz = Object.freeze([1, 2]); function w() { fz[0] = 9; fz[1]++; return fz.join(); } console.log(w());",
        "'use strict'; const fz = Object.freeze([1, 2]); function w() { try { fz[0] = 9; } catch (e) { console.log(e.name); } } w();",
        "const big = [1n, 2n]; function w() { big[0] += 1n; return big.join(); } console.log(w());",
        "const arr = [1, , 3]; function w() { return [arr[0], arr[1], arr[2], arr[5]].join(); } console.log(w());",
    ];
    for src in cases {
        assert_eq!(main_with(src, true), main_with(src, false), "{src}");
    }
}

#[test]
fn top_level_nested_loops_run_compiled_with_the_same_results() {
    let cases = [
        "let s = 0; { for (let i = 0; i < 10; i++) s += i; } console.log(s);",
        "let s = 0; if (s === 0) { for (let i = 0; i < 5; i++) { s += i; } } else { s = -1; } console.log(s);",
        "let s = 0; const a = [1, 2, 3]; for (const v of a) { s += v; } console.log(s);",
        "let s = ''; const o = { x: 1, y: 2 }; for (const k in o) { s += k; } console.log(s);",
        "let s = 0; try { for (let i = 0; i < 5; i++) { if (i == 3) throw new Error('t' + i); s += i; } } catch (e) { console.log(e.message, s); } finally { s += 100; } console.log(s);",
        "let s = 0; switch (1) { case 1: for (let i = 0; i < 3; i++) s += i; break; default: s = -1; } console.log(s);",
        "let s = 0; lbl: for (let i = 0; i < 3; i++) { for (let j = 0; j < 3; j++) { if (j == 1) continue lbl; s++; } } console.log(s);",
        "let s = 1; { let s = 5; for (let i = 0; i < 3; i++) s += i; console.log(s); } console.log(s);",
        "let k = 0; { class C { m() { return 1; } } for (let i = 0; i < 3; i++) k += new C().m(); } console.log(k);",
        "var v = 0; { for (var i = 0; i < 3; i++) v += i; } console.log(v, i);",
        "let r = 0; { function f() { return 2; } for (let i = 0; i < 3; i++) r += f(); } console.log(r);",
        "const arr = [1, 2, 3]; let s = 0; for (const x of arr) { if (x == 2) continue; s += x; } console.log(s);",
        "let s = 0; for (const [a, b] of [[1, 2], [3, 4]]) { s += a * b; } console.log(s);",
        "let s = 0; const it = { [Symbol.iterator]() { let n = 0; return { next() { return n < 3 ? { value: n++, done: false } : { value: undefined, done: true }; }, return() { console.log('closed'); return {}; } }; } }; for (const v of it) { if (v == 1) break; s += v; } console.log(s);",
        "try { for (const v of null) {} } catch (e) { console.log(e.name); }",
        "let s = 0; if (true) for (let i = 0; i < 3; i++) s += i; console.log(s);",
        "let s = 0; for (let i = 0; i < 3; i++) { setTimeout(() => console.log('t', i, s), 0); s += i; }",
    ];
    for src in cases {
        assert_eq!(main_with(src, true), main_with(src, false), "{src}");
    }
}

#[test]
fn objects_from_one_literal_share_their_property_name_allocations() {
    let mut it = Interp::new();
    it.run("var a = { x: 1, y: 2, 3: 'n', 'q-r': 4 }, b = { x: 5, y: 6, 3: 'm', 'q-r': 7 }; var c = {}; c.dyn = 1; Object.defineProperty(c, 'z', { value: 1 });")
        .unwrap_or_else(|_| panic!("run"));
    let keys = |it: &mut Interp, name: &str| -> Vec<Rc<str>> {
        let Some(Value::Object(o)) = it.lookup(&it.global.clone(), name) else {
            panic!("{name}")
        };
        let props = o.raw_props.borrow();
        props.iter().map(|p| p.key.clone()).collect()
    };
    let (a, b) = (keys(&mut it, "a"), keys(&mut it, "b"));
    assert_eq!(a.len(), 4);
    for (x, y) in a.iter().zip(&b) {
        assert_eq!(x, y);
        assert!(Rc::ptr_eq(x, y), "{x:?} is one allocation");
    }
    // property order is unchanged: integer keys first, then insertion order
    assert_eq!(
        one("var o = { b: 1, 2: 'x', a: 2, 1: 'y' }; console.log(Object.keys(o).join())"),
        "1,2,b,a"
    );
}

#[test]
fn a_promise_with_a_boxed_kind_still_settles_and_chains() {
    assert_eq!(
        run_loop(
            "var log = []; var p = new Promise(function (res) { res(1); }); p.then(function (v) { log.push('a' + v); return v + 1; }) \
             .then(function (v) { log.push('b' + v); throw new Error('boom'); }).catch(function (e) { log.push(e.message); }) \
             .finally(function () { console.log(log.join(), p instanceof Promise); });"
        ),
        "a1,b2,boom true"
    );
    assert_eq!(
        run_loop("Promise.all([Promise.resolve(1), 2]).then(function (r) { console.log('all' + r.join('')); });"),
        "all12"
    );
}

#[test]
fn the_lazy_key_index_of_a_large_object_survives_delete_add_and_reorder() {
    // past `INDEX_MIN` properties an object builds its (boxed) key index; every operation must still agree with order
    assert_eq!(
        one("var o = {}; for (var i = 0; i < 40; i++) o['p' + i] = i; delete o.p3; delete o.p39; o.p3 = 'again'; o.zz = 1; \
             var ks = Object.keys(o); console.log(ks.length, ks[0], ks[2], ks[ks.length - 2], ks[ks.length - 1], o.p20, o.p3, o.p39, 'p38' in o)"),
        "40 p0 p2 p3 zz 20 again undefined true"
    );
    // a small object never builds the index; growing it past the limit does, and `Object.assign`/spread copy faithfully
    assert_eq!(
        one("var s = { a: 1, b: 2 }; for (var i = 0; i < 30; i++) s['k' + i] = i; var c = Object.assign({}, s); var d = { ...s }; \
             console.log(Object.keys(c).length, Object.keys(d).length, c.k29, d.a, JSON.stringify(c) === JSON.stringify(s))"),
        "32 32 29 1 true"
    );
    // property redefinition and class instances with many fields keep working through the index
    assert_eq!(
        one("class K { constructor() { for (var i = 0; i < 25; i++) this['f' + i] = i; } } var x = new K(); \
             Object.defineProperty(x, 'f7', { value: 'seven', enumerable: false }); \
             console.log(Object.keys(x).length, x.f7, x.f24, Object.getOwnPropertyNames(x).length)"),
        "24 seven 24 25"
    );
}

#[test]
fn a_warmed_up_property_site_sees_every_later_change_of_the_slot() {
    // one read site and one write site, hit first, then the slot changes under them
    assert_eq!(
        one("function r(o) { return o.b; } function w(o, v) { o.b = v; return o.b; } var o = { a: 1, b: 2 }; var out = []; \
             for (var i = 0; i < 5; i++) out = [r(o), w(o, 3)]; \
             delete o.a; out.push(r(o), w(o, 4)); \
             delete o.b; out.push(r(o), w(o, 5)); \
             Object.defineProperty(o, 'b', { writable: false }); out.push(w(o, 6)); \
             Object.defineProperty(o, 'b', { get: function () { return 'got'; }, configurable: true }); out.push(r(o), w(o, 7)); \
             var f = { b: 8 }; w(f, 8); Object.freeze(f); out.push(w(f, 9)); \
             var p = Object.create({ b: 'inherited' }); out.push(r(p), w(p, 'own'), r(p)); \
             console.log(out.join())"),
        "3,3,3,4,,5,5,got,got,8,inherited,own,own"
    );
}

#[test]
fn shared_property_names_keep_every_key_semantic() {
    assert_eq!(
        one("var s = Symbol('k'); var o = { a: 1, [s]: 2, ['c' + 1]: 3, __proto__: { inh: 1 }, '__proto__x': 4 }; \
             console.log(Object.keys(o).join(), Object.getOwnPropertySymbols(o).length, o.inh, o.c1, o.__proto__x, \
             Object.getPrototypeOf(o).inh)"),
        "a,c1,__proto__x 1 1 3 4 1"
    );
    // a computed `__proto__` key is an ordinary own property, and the literal form sets the prototype
    assert_eq!(
        one("var k = '__proto__'; var o = { [k]: 5 }; console.log(Object.keys(o).join(), Object.getPrototypeOf(o) === Object.prototype)"),
        "__proto__ true"
    );
    // a mutated property does not rename another object's key; deleting and re-adding keeps order
    assert_eq!(
        one("var a = { x: 1, y: 2 }, b = { x: 3, y: 4 }; delete a.x; a.x = 9; console.log(Object.keys(a).join(), Object.keys(b).join(), b.x)"),
        "y,x x,y 3"
    );
    // very many distinct names still work (the shared table is bounded)
    assert_eq!(
        one("var o = {}; for (var i = 0; i < 6000; i++) o['k' + i] = i; var n = 0; for (var k in o) n += o[k]; console.log(Object.keys(o).length, n)"),
        "6000 17997000"
    );
}

/// A registry-shaped bundle of `factories` (key, function text), with the `__thaw_bundle_factory_spans` index
/// when `indexed` (the layout `render_bundle_mode` writes).
fn indexed_bundle(factories: &[(&str, &str)], entry: &str, indexed: bool) -> String {
    let mut out = String::from("module.exports = (function(require) {\nvar __thaw_bundle_x = 1;\n");
    let anchor = out.len();
    out.push_str("var __thaw_bundle_factories = {\n");
    let mut spans = Vec::new();
    for (key, text) in factories {
        out.push_str(&format!("\"{key}\": "));
        let lo = out.len() - anchor;
        out.push_str(text);
        spans.push(format!("[\"{key}\",{lo},{},false]", out.len() - anchor));
        out.push_str(",\n");
    }
    out.push_str("};\n");
    if indexed {
        out.push_str(&format!(
            "var __thaw_bundle_factory_spans = [{}];\n",
            spans.join(",")
        ));
    }
    out.push_str("var __thaw_bundle_require_maps = { \"a/index.js\": {\"./b\": \"b/index.js\", \"./bad\": \"bad/index.js\"}, \"b/index.js\": {}, \"bad/index.js\": {}, };\n");
    out.push_str(&format!(
        "var __thaw_bundle_entry_key = \"{entry}\";\n}})(globalThis.require);"
    ));
    out
}

const LAZY_FACTORIES: &[(&str, &str)] = &[
    (
        "a/index.js",
        "function(module, exports, require) {\n  var b = require('./b');\n  exports.sum = function (x) { return b.add(x, 1); };\n  exports.src = b.add.toString();\n  exports.where = function () { return new Error('here').stack.split('\\n')[1]; };\n  exports.loadBad = function () { try { require('./bad'); return 'no error'; } catch (e) { return e.name; } };\n}",
    ),
    (
        "b/index.js",
        "function(module, exports, require) {\n  exports.add = function (x, y) { return x + y; };\n}",
    ),
    ("bad/index.js", "function(module, exports, require) {\n  var = ;\n}"),
];

#[test]
fn lazy_bundle_runs_and_matches_the_whole_parse() {
    let lazy_text = indexed_bundle(LAZY_FACTORIES, "a/index.js", true);
    let eager_text = indexed_bundle(LAZY_FACTORIES, "a/index.js", false);
    // the whole parse rejects the bad module; a lazy load only fails when it is required
    assert!(crate::scan::parse_bundle(&lazy_text).is_err());
    assert!(crate::scan::parse_bundle_lazy(&lazy_text).is_some());
    assert!(crate::scan::parse_bundle_lazy(&eager_text).is_none());
    let mut p = crate::host::Package::load(&lazy_text).unwrap();
    assert!(matches!(p.call("sum", &[Native::Number(2.0)]), Ok(Native::Number(n)) if n == 3.0));
    assert!(matches!(p.call("loadBad", &[]), Ok(Native::Str(s)) if s == "SyntaxError"));
    // the same bundle without the bad module: source text and stack positions equal the whole parse's
    let good = &LAZY_FACTORIES[..2];
    let mut lazy = crate::host::Package::load(&indexed_bundle(good, "a/index.js", true)).unwrap();
    let mut eager = crate::host::Package::load(&indexed_bundle(good, "a/index.js", false)).unwrap();
    assert_eq!(
        format!("{:?}", lazy.get("src")),
        format!("{:?}", eager.get("src"))
    );
    let (l, e) = (lazy.call("where", &[]), eager.call("where", &[]));
    assert_eq!(format!("{l:?}"), format!("{e:?}"));
}

#[test]
fn lazy_index_that_does_not_match_the_text_falls_back_to_the_whole_parse() {
    let text = indexed_bundle(&LAZY_FACTORIES[..2], "a/index.js", true);
    // an edit inside the first factory moves every later offset: the index no longer describes the text
    let shifted = text.replacen("exports.sum", "exports.sumx", 1);
    assert!(crate::scan::parse_bundle_lazy(&shifted).is_none());
    let mut p = crate::host::Package::load(&shifted).unwrap();
    assert!(matches!(p.call("sumx", &[Native::Number(2.0)]), Ok(Native::Number(n)) if n == 3.0));
    // a line the host puts before the bundle does not matter: offsets are relative
    let prefixed = format!("/* host line */\n{text}");
    assert!(crate::scan::parse_bundle_lazy(&prefixed).is_some());
}

#[test]
fn lazy_bundle_substitutes_worker_threads_and_stubs_undici_like_the_whole_parse() {
    let factories = [
        (
            "cheerio/index.js",
            "function(module, exports, require) {\n  var u = require('undici'); exports.n = 1;\n}",
        ),
        (
            "undici/index.js",
            "function(module, exports, require) {\n  exports.q = 2;\n}",
        ),
        (
            "node:worker_threads",
            "function(module, exports, require) {\n  require('node:stream'); exports.old = 1;\n}",
        ),
    ];
    let text = indexed_bundle(&factories, "cheerio/index.js", true)
        .replace(
            "var __thaw_bundle_require_maps = {",
            "var __thaw_bundle_require_maps = { \"cheerio/index.js\": {\"undici\": \"undici/index.js\"}, \"node:worker_threads\": {\"node:stream\": \"x\"},",
        );
    let lazy = crate::scan::parse_bundle_lazy(&text).expect("indexed");
    let whole = crate::scan::parse_bundle(&text).ok().unwrap();
    assert_eq!(lazy.require_maps, whole.require_maps);
    let mut a: Vec<&str> = lazy.factory_keys().collect();
    let mut b: Vec<&str> = whole.factory_keys().collect();
    a.sort();
    b.sort();
    assert_eq!(a, b);
    assert!(lazy.lazy.iter().all(|(k, _, _)| k != "node:worker_threads"));
    assert!(lazy
        .factories
        .iter()
        .any(|(k, _)| k == "node:worker_threads"));
}
