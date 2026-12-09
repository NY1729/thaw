//! Per-iteration `for` environment, catch-parameter scope, strict unresolvable assignment, template `\8`.
use super::*;

fn run(src: &str) -> String {
    let mut it = Interp::new();
    let v = it.run_sloppy(src).expect("runs");
    it.to_str(&v).to_string()
}

#[test]
fn for_initializer_closures_keep_the_initial_bindings() {
    let src = "var before, test, run = true;\
        for (let x = 'outside', _ = before = function () { return x; }; run && (x = 'inside', test = function () { return x; }); ) run = false;\
        [before(), test()].join()";
    assert_eq!(run(src), "outside,inside");
}

#[test]
fn catch_pattern_initializers_do_not_see_block_lexicals() {
    let src = "var p, b; let x = 'outside';\
        try { throw []; } catch ([_ = p = function () { return x; }]) { b = function () { return x; }; let x = 'inside'; }\
        [p(), b()].join()";
    assert_eq!(run(src), "outside,inside");
}

#[test]
fn strict_assignment_to_a_global_the_right_side_creates_throws() {
    let src = "'use strict'; var r; try { undeclared = (this.undeclared = 5); r = 'no'; } catch (e) { r = e.name; }\
        r + ',' + (typeof undeclared)";
    assert_eq!(run(src), "ReferenceError,number");
}

#[test]
fn template_8_and_9_are_not_escapes() {
    let src = "(function (s) { return String(s[0]) + ',' + s.raw[0]; })`\\8`";
    assert_eq!(run(src), "undefined,\\8");
}
