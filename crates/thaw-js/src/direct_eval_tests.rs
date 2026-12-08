//! Golden tests for direct `eval`: each `tests/eval/*.js` probe runs under the interpreter and must
//! print what Node 22 prints (its `.txt` next to it). The `.txt` files come from `node <probe>.js`.
//! Stack-trace lines are compared by their message part only: V8 frame text is shape-only.
use super::*;

/// The probes run as main CommonJS modules, as Node runs them: sloppy, inside the module wrapper.
const SCOPE_JS: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/eval/eval_scope.js");
const SCOPE_TXT: &str = include_str!("../tests/eval/eval_scope.txt");
const ERRORS_JS: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/eval/eval_errors.js");
const ERRORS_TXT: &str = include_str!("../tests/eval/eval_errors.txt");
const MISC_JS: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/eval/eval_misc.js");
const MISC_TXT: &str = include_str!("../tests/eval/eval_misc.txt");
const VARENV_JS: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/eval/eval_varenv.js");
const VARENV_TXT: &str = include_str!("../tests/eval/eval_varenv.txt");

/// The console lines the probe at `path` prints (event loop included).
fn probe_output(path: &str) -> Vec<String> {
    let mut it = Box::new(Interp::new());
    let ran = it.run_main_file(path);
    it.flush_partial();
    let mut out = it.out.clone();
    if let Err(Ctl::Throw(v)) = ran {
        out.push(format!("Uncaught {}", it.to_str(&v)));
    }
    out
}

/// Each line cut to its message: frame lines (`    at ...`) and the `|    at ` tail of a probe's
/// stack summary are dropped.
fn normalize(lines: &[String]) -> Vec<String> {
    lines
        .iter()
        .filter(|l| !l.starts_with("    at "))
        .map(|l| {
            l.split("|    at ")
                .next()
                .unwrap_or_default()
                .trim_end()
                .to_string()
        })
        .collect()
}

/// A probe line thaw-js is known not to match yet. `Message` lines only need the same error class
/// (V8 and the SWC parser word the same early error differently); `Divergence` lines may differ in any
/// way. Each entry must still mismatch, or the test fails until the entry is removed.
enum Gap {
    Message(&'static str, &'static str),
    // no gap needs it today; the hook stays for a future probe line that differs in more than wording
    #[allow(dead_code)]
    Divergence(&'static str, &'static str),
}

use Gap::{Divergence, Message};

const SCOPE_GAPS: &[Gap] = &[
    Message("yield-in-eval THROW SyntaxError: Unexpected number", "parser message text"),
    Message("field-arguments THROW SyntaxError: 'arguments' is not allowed in class field initializer or static initialization block", "parser message text"),
    Message("labels THROW SyntaxError: Undefined label 'a'", "parser message text"),
    Message("return-in-eval THROW SyntaxError: Illegal return statement", "parser message text"),
    Message("strict-arguments-assign THROW SyntaxError: Unexpected eval or arguments in strict mode", "parser message text"),
    Message("strict-eval-name THROW SyntaxError: Unexpected eval or arguments in strict mode", "parser message text"),
];

const ERRORS_GAPS: &[Gap] = &[
    Message(
        "SyntaxError: Unexpected end of input",
        "parser message text",
    ),
    Message("SyntaxError: Unexpected number", "parser message text"),
    Message("SyntaxError: Unexpected token '}'", "parser message text"),
    Message(
        "SyntaxError: Invalid or unexpected token",
        "parser message text",
    ),
    Message("SyntaxError: Unexpected token '{'", "parser message text"),
    Message(
        "SyntaxError: Unexpected identifier 'b'",
        "parser message text",
    ),
    Message(
        "SyntaxError: Invalid left-hand side in assignment",
        "parser message text",
    ),
    Message(
        "SyntaxError: 'super' keyword unexpected here",
        "parser message text",
    ),
    Message(
        "SyntaxError: await is only valid in async functions and the top level bodies of modules",
        "parser message text",
    ),
    Message(
        "SyntaxError: Illegal break statement",
        "parser message text",
    ),
    Message(
        "SyntaxError: Strict mode code may not include a with statement",
        "parser message text",
    ),
    Message(
        "SyntaxError: Octal literals are not allowed in strict mode.",
        "parser message text",
    ),
    Message(
        "SyntaxError: Illegal return statement",
        "parser message text",
    ),
];

/// The error class word (`SyntaxError`, `TypeError`, ...) in an expected probe line, if any.
fn error_class(line: &str) -> Option<&str> {
    let end = line.find("Error: ")? + "Error".len();
    let start = line[..end]
        .rfind(|c: char| !c.is_ascii_alphabetic())
        .map_or(0, |i| i + 1);
    Some(&line[start..end])
}

fn check_golden(path: &str, golden: &str, base: &[Gap]) {
    let gaps: Vec<&Gap> = base.iter().collect();
    let actual = normalize(&probe_output(path));
    let expected: Vec<String> = golden.lines().map(str::to_string).collect();
    let expected = normalize(&expected);
    let mut used = vec![false; gaps.len()];
    let mut diffs = Vec::new();
    for i in 0..actual.len().max(expected.len()) {
        let (a, e) = (
            actual.get(i).map_or("", String::as_str),
            expected.get(i).map_or("", String::as_str),
        );
        if a == e {
            continue;
        }
        let known = gaps.iter().position(|g| match g {
            Message(line, _) | Divergence(line, _) => *line == e,
        });
        match known {
            Some(k) if matches!(gaps[k], Divergence(..)) => used[k] = true,
            Some(k) if error_class(e).is_some_and(|c| a.contains(c)) => used[k] = true,
            _ => diffs.push(format!("line {}: node {e:?} / thaw-js {a:?}", i + 1)),
        }
    }
    for (k, g) in gaps.iter().enumerate() {
        let (line, reason) = match g {
            Message(l, r) | Divergence(l, r) => (*l, *r),
        };
        // an entry for a line this golden does not have is not stale
        if !used[k] && expected.iter().any(|e| e == line) {
            diffs.push(format!("stale gap entry (now matches; {reason}): {line:?}"));
        }
    }
    assert!(
        diffs.is_empty(),
        "eval golden mismatch:\n{}",
        diffs.join("\n")
    );
}

#[test]
fn direct_eval_scope_golden() {
    check_golden(SCOPE_JS, SCOPE_TXT, SCOPE_GAPS);
}

#[test]
fn direct_eval_errors_golden() {
    check_golden(ERRORS_JS, ERRORS_TXT, ERRORS_GAPS);
}

#[test]
fn direct_eval_misc_golden() {
    check_golden(MISC_JS, MISC_TXT, &[]);
}

#[test]
fn direct_eval_varenv_golden() {
    check_golden(VARENV_JS, VARENV_TXT, &[]);
}

// A named function expression's own name is an immutable binding: a sloppy write is dropped, a strict one throws;
// a `var`, parameter or function declaration of the same name shadows it.
#[test]
fn function_expression_self_name_is_immutable_and_shadowable() {
    let mut it = Interp::new();
    it.run("var out = []; var f = function g() { g = 1; return typeof g; }; out.push(f());\
        var h = function g2() { 'use strict'; try { g2 = 1; } catch (e) { return e.constructor.name; } return 'no'; }; out.push(h());\
        out.push((function g3() { var g3 = 5; return g3; })(), (function g4(g4) { return g4; })(3), (function g5() { function g5() { return 7; } return g5(); })(), (function g6() { var g6; return typeof g6; })());")
        .expect("runs");
    let v = it.run("out.join()").expect("joins");
    assert_eq!(
        it.to_str(&v).to_string(),
        "function,TypeError,5,3,7,undefined"
    );
}

// Completion values of try/catch/finally and with (ECMA-262 UpdateEmpty).
#[test]
fn try_and_with_completion_values() {
    let mut it = Interp::new();
    let v = it
        .run(
            "[eval('1; try { } catch (e) { }'), eval('2; try { 3; } catch (e) { }'), eval('6; try { 7; } catch (e) { 8; }'), \
             eval('1; try { throw null; } catch (e) { } finally { }'), eval('6; try { throw null; } catch (e) { 7; } finally { 8; }'), \
             eval('99; do { -99; try { 39 } catch (e) { -1 } finally { 42; break; -2 }; } while (false);'), \
             eval('99; do { -99; try { 39 } catch (e) { -1 } finally { break; -2 }; } while (false);'), \
             eval('1; with({}) { }'), eval('2; with({}) { 3; }')].join()",
        )
        .expect("runs");
    assert_eq!(it.to_str(&v).to_string(), ",3,7,,7,42,,,3");
}

// Annex B: a call expression as an assignment target runs the call, then throws a ReferenceError (strict: SyntaxError);
// eval code's let/const are in their temporal dead zone from the start.
#[test]
fn call_assignment_targets_and_eval_tdz() {
    let mut it = Interp::new();
    let v = it
        .run_sloppy(
            "var log = []; function f() { log.push('f'); return {}; } function g() { log.push('g'); return 1; }\
             var r = [];\
             try { f() = g(); } catch (e) { r.push(e.constructor.name); }\
             try { f() += g(); } catch (e) { r.push(e.constructor.name); }\
             try { f()++; } catch (e) { r.push(e.constructor.name); }\
             try { for (f() in [1]) {} } catch (e) { r.push(e.constructor.name); }\
             try { (0, eval)('\"use strict\"; f() = 1'); } catch (e) { r.push(e.constructor.name); }\
             try { eval('typeof x; let x;'); } catch (e) { r.push(e.constructor.name); }\
             r.join() + '|' + log.join()",
        )
        .expect("runs");
    assert_eq!(it.to_str(&v).to_string(), "ReferenceError,ReferenceError,ReferenceError,ReferenceError,SyntaxError,ReferenceError|f,f,f,f");
}

// `with` environment records ask HasProperty again for GetBindingValue / SetMutableBinding (observable through a
// Proxy), and `==` propagates errors from an object operand's ToPrimitive.
#[test]
fn with_proxy_environment_trap_order_and_loose_equals_errors() {
    let mut it = Interp::new();
    let v = it
        .run_sloppy(
            "var log = []; var proxy = new Proxy({ p: 0 }, { has(t, k) { log.push('has:' + String(k)); return Reflect.has(t, k); },\
               get(t, k, r) { log.push('get:' + String(k)); return Reflect.get(t, k, r); },\
               set(t, k, v, r) { log.push('set:' + String(k)); return Reflect.set(t, k, v, r); } });\
             with (proxy) { p = 1; }\
             var y = {}; y[Symbol.toPrimitive] = function () { throw new RangeError('x'); };\
             var out = log.join(); try { 0 == y; } catch (e) { out += '|' + e.constructor.name; } out",
        )
        .expect("runs");
    assert_eq!(
        it.to_str(&v).to_string(),
        "has:p,get:Symbol(Symbol.unscopables),has:p,set:p|RangeError"
    );
}

// Operator leftovers: update expressions resolve their reference once, `+` rejects a Symbol returned by
// Symbol.toPrimitive, `delete` evaluates a call operand and refuses non-configurable globals, `typeof` runs a
// global accessor's getter once.
#[test]
fn update_delete_typeof_and_symbol_addition_leftovers() {
    let mut it = Interp::new();
    let v = it
        .run_sloppy(
            "var r = []; var scope = { get x() { delete this.x; return 2; } }; with (scope) { x++; } r.push(scope.x);\
             var y = { [Symbol.toPrimitive]() { return Symbol.toPrimitive; } };\
             try { 0 + y; } catch (e) { r.push(e.constructor.name); }\
             var called = false; r.push(delete (function () { called = true; })(), called, delete NaN);\
             var n = 0; Object.defineProperty(this, 'acc', { get() { n++; return 1; } }); r.push(typeof acc, n);\
             var o = { valueOf() { return 1; } }; var z = o++; r.push(z, o); r.join()",
        )
        .expect("runs");
    assert_eq!(
        it.to_str(&v).to_string(),
        "3,TypeError,true,true,false,number,1,1,2"
    );
}

// A "use strict" script's let/const/class is a lexical global: a later indirect eval and script see it, and an
// indirect eval `var` of the same name is a SyntaxError; deleting a defineProperty'd global removes it entirely.
#[test]
fn strict_script_lexicals_are_global_and_delete_removes_defined_globals() {
    let mut it = Interp::new();
    it.install_eval_script();
    it.run_sloppy("__thaw_eval_script(\"'use strict'; let sx = 1; const sc = 2;\");")
        .expect("strict script runs");
    let v = it
        .run_sloppy(
            "var r = [(0, eval)('sx + sc')]; (0, eval)('sx = 5'); r.push(sx);\
             try { (0, eval)('var sx;'); } catch (e) { r.push(e.constructor.name); }\
             Object.defineProperty(this, 'gf', { enumerable: false, writable: false, configurable: true });\
             eval('function gf() {}'); r.push(delete this.gf, Object.getOwnPropertyDescriptor(this, 'gf')); r.join()",
        )
        .expect("runs");
    assert_eq!(it.to_str(&v).to_string(), "3,5,SyntaxError,true,");
}

// A module-level `using` binds its name for `export { x }`, and `await using` makes the module asynchronous.
#[test]
fn module_level_using_is_exportable_and_await_using_is_top_level_await() {
    let e = crate::esm::convert_entry("export let d = false; using r = null; export { r };")
        .expect("converts");
    assert!(!e.tla);
    let e = crate::esm::convert_entry("await using a = null; export { a };").expect("converts");
    assert!(e.tla);
}

// `for (using x of E)`: E sees the loop's own `x` in its temporal dead zone.
#[test]
fn for_of_using_head_expression_sees_the_binding_in_its_tdz() {
    let mut it = Interp::new();
    let v = it
        .run_sloppy(
            "var r = []; try { let x = { [Symbol.dispose]() { } }; for (using x of [x]) { } r.push('no'); } catch (e) { r.push(e.constructor.name); }\
             var ok = 0; for (using y of [{ [Symbol.dispose]() { ok++; } }, null]) { } r.push(ok); r.join()",
        )
        .expect("runs");
    assert_eq!(it.to_str(&v).to_string(), "ReferenceError,1");
}

// `using of` heads: a plain loop declaring `of`, and `await using of of` iterating into `of`.
#[test]
fn using_of_heads_declare_a_binding_named_of() {
    let mut it = Interp::new();
    let v = it
        .run_sloppy(
            "var n = 0; for (using of = null; n < 2; n++) { } \
             async function f() { for (await using of of []) { } } f().then(() => 0); 'ok'",
        )
        .expect("runs");
    assert_eq!(it.to_str(&v).to_string(), "ok");
}
