use super::*;

fn run_loop(src: &str) -> String {
    let mut it = Interp::new();
    it.run(src).expect("script runs");
    it.run_event_loop().expect("loop runs");
    it.out.join("|")
}

// Sloppy `arguments[i]` aliases parameter i until the index is deleted, made an accessor or made read-only.
// Expected values recorded with Node v22.
#[test]
fn mapped_arguments_alias_parameters() {
    assert_eq!(
        run_loop(
            r##"function f(a, b) { arguments[0] = 9; b = 7; return [a, arguments[1], arguments.length].join(); }
function g(a) { Object.defineProperty(arguments, '0', { writable: false }); a = 5; return arguments[0] + ',' + a; }
function h(a) { delete arguments[0]; a = 4; return arguments[0] + ',' + (0 in arguments); }
function k(a) { 'use strict'; arguments[0] = 2; return a; }
function m(a) { Object.defineProperty(arguments, '0', { value: 42 }); return a; }
function d(a, a2, a3) { a3 = 1; return arguments.length + ',' + arguments[2]; }
console.log([f(1, 2), f(1), g(3), h(1), k(1), m(1), d(1, 2)].join(';'));"##
        ),
        "9,7,2;9,,1;3,5;undefined,false;1;42;2,undefined"
    );
}

// `f.caller` is the sloppy function whose call is below f's innermost one, `null` at the top level.
#[test]
fn function_caller_is_the_calling_sloppy_function() {
    assert_eq!(
        run_loop(
            "function f() { return f.caller; } function g() { return f(); } function s() { 'use strict'; return f(); }\nfunction h() { return arguments.callee.caller; } function k() { return h(); }\nconsole.log([g() === g, f() === null, s() === null, k() === k].join());"
        ),
        "true,true,true,true"
    );
}
