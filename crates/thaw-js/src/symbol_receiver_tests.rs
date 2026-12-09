//! A primitive symbol takes no property and has no own property.
use super::*;

fn run(src: &str) -> String {
    let mut it = Interp::new();
    let v = it.run_sloppy(src).expect("runs");
    it.to_str(&v).to_string()
}

#[test]
fn symbol_primitive_refuses_writes_and_owns_nothing() {
    let src = "'use strict'; var s = Symbol('x'), out = [];\
        function t(f) { try { f(); return 'no'; } catch (e) { return e.name; } }\
        out.push(t(function () { s.a = 0; }), t(function () { s['a' + 'b'] = 0; }), t(function () { s[62] = 0; }), t(function () { s.toString = 0; }));\
        out.push(s.a, Symbol().hasOwnProperty('description'), Object.hasOwn(Object(s), 'description'), s.description);\
        out.join()";
    assert_eq!(
        run(src),
        "TypeError,TypeError,TypeError,TypeError,,false,false,x"
    );
}
