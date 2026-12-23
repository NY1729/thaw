//! PR A of the inner-function plan (TJ157): analysis bookkeeping only. Name levels, `needs_scope` and the
//! verdict of a captured block binding are checked here; the other verdicts stay pinned by analyze_tests.rs.

use super::{analyze, CompileMode, Interp};
use crate::{FuncDef, Kind, Value};
use std::rc::Rc;

fn def_of(src: &str) -> Rc<FuncDef> {
    let mut it = Interp::with_compile_mode(CompileMode::Off);
    let v = it
        .run_sloppy(&format!("{src}\nf"))
        .unwrap_or_else(|_| panic!("source did not run: {src}"));
    let Value::Object(o) = v else {
        panic!("f is not an object: {src}");
    };
    let def = match &*o.kind.borrow() {
        Kind::Closure { def, .. } => def.clone(),
        _ => panic!("f is not a closure: {src}"),
    };
    def
}

/// `name:level` for every declared name (sorted).
fn levels(src: &str) -> String {
    let plan = analyze(&def_of(src));
    let mut v: Vec<String> = plan
        .names
        .iter()
        .map(|n| format!("{}:{}", n.name, n.level))
        .collect();
    v.sort();
    v.join(" ")
}

fn needs(src: &str) -> bool {
    analyze(&def_of(src)).needs_scope
}

#[test]
fn name_levels_are_function_body_or_block() {
    assert_eq!(
        levels("function f(a) { var v = 0; let t = 1; { let u = 2; } return a + t + v }"),
        "a:0 t:1 u:2 v:0"
    );
}

#[test]
fn needs_scope_follows_captures_strictness_and_this() {
    // no inner function: never a frame scope
    assert!(!needs("function f(a) { var b = a; return b }"));
    // a closure naming a local of the function
    assert!(needs("function f() { var n = 0; return () => n }"));
    // a closure naming only globals
    assert!(!needs("function f() { return () => Math }"));
    // a strict function with a closure, even with no captured name
    assert!(needs("function f() { 'use strict'; return () => 1 }"));
    // an arrow in a non-arrow function reads `this`
    assert!(needs("function f() { return () => this }"));
    // an arrow inside an arrow, naming nothing
    assert!(!needs("var f = () => () => 1"));
    // an arrow inside an arrow, naming the outer parameter
    assert!(needs("var f = (x) => () => x"));
}

#[test]
fn captured_block_binding_compiles() {
    let src =
        "function f() { var fs = []; for (let i = 0; i < 2; i++) { fs.push(() => i) } return fs }";
    assert_eq!(analyze(&def_of(src)).verdict(), Ok(()));
    let mut it = Interp::with_compile_mode(CompileMode::On);
    it.compile_after = 1;
    it.run(&format!("{src}\nf(); f();")).unwrap();
    assert!(it.cstats.compiled() >= 1);
}
