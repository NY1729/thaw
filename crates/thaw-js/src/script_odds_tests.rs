//! Script-goal corners: `await` as an identifier, Annex B `for (var a = init in obj)`, for-in skipping deleted keys,
//! `var x = init` inside `with`, class NamedEvaluation in object literals and destructuring defaults.
use super::*;

fn run(src: &str) -> String {
    let mut it = Interp::new();
    it.run_sloppy(src).expect("script runs");
    it.out.join("|")
}

#[test]
fn await_is_an_identifier_in_a_script() {
    assert_eq!(
        run("var await = 0; await = 1; await: 2; console.log(await)"),
        "1"
    );
}

#[test]
fn for_in_var_initializer_runs_first() {
    let s = "var e=0;for (var a = ++e in {}); var stored; for (var b = 0 in stored = b, {}); console.log(e, a, b, stored)";
    assert_eq!(run(s), "1 1 0 0");
}

#[test]
fn for_in_skips_keys_deleted_before_their_turn() {
    let s = "var o={a:1,b:2,c:3},seen='';for (var k in o){delete o.b;seen+=k}console.log(seen)";
    assert_eq!(run(s), "ac");
}

#[test]
fn var_initializer_in_with_keeps_the_resolved_object() {
    let s = "var obj={t:1};with(obj){var t=delete obj.t}console.log(obj.t, t)";
    assert_eq!(run(s), "true undefined");
}

#[test]
fn anonymous_class_is_named_before_its_static_fields() {
    let s = "var o={k:class{static f=this.name}};var {x=class{static f=this.name}}={};console.log(o.k.f,x.f)";
    assert_eq!(run(s), "k x");
}
