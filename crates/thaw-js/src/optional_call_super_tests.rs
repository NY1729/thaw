//! Parenthesised and optional calls keep `this`; `super(..)` evaluates to `this` and finds the super constructor
//! through the class's current [[Prototype]].
use super::*;

fn run(src: &str) -> String {
    let mut it = Interp::new();
    let v = it.run_sloppy(src).unwrap_or_else(|e| match e {
        Ctl::Throw(v) => panic!("threw {}", it.to_str(&v)),
        _ => panic!("stray"),
    });
    it.to_str(&v).to_string()
}

#[test]
fn parenthesised_and_optional_calls_keep_this() {
    let out = run(
        "const a = { b() { return this._b; }, _b: { c: 42 } };\
         class Base { method() { return this; } }\
         class Foo extends Base { m() { return super.method?.() === this; } }\
         [a?.b().c, (a?.b)().c, a.b?.().c, (a.b)?.().c, a?.b?.().c, (a?.b)?.().c, (a.b)().c, new Foo().m(), (void 0)?.b, ((void 0)?.b)?.()].join()",
    );
    assert_eq!(out, "42,42,42,42,42,42,42,true,,");
}

#[test]
fn super_call_value_and_non_constructor_prototype() {
    let out = run(
        "var custom = {}; var value;\
         function Parent() { return custom; }\
         class Child extends Parent { constructor() { value = super(); } }\
         new Child();\
         var evaluated = false, caught;\
         class C extends Object { constructor() { try { super(evaluated = true); } catch (e) { caught = e; } } }\
         Object.setPrototypeOf(C, parseInt);\
         try { new C(); } catch (_) {}\
         [value === custom, evaluated, caught instanceof TypeError].join()",
    );
    assert_eq!(out, "true,true,true");
}
