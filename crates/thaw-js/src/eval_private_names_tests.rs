//! A direct `eval` may name only the private names of the classes around the call; any other `#x` is an early
//! SyntaxError, so none of the text runs.
use super::*;

#[test]
fn direct_eval_private_names_must_be_declared_by_an_enclosing_class() {
    let mut it = Interp::new();
    let v = it
        .run_sloppy(
            "var ran = 0, out = [];\
             class C { #x = 1; static #s = 2; #a = 3; \
               ok() { return eval('this.#x + C.#s + this.#a'); } \
               bad() { return eval('ran = 1; this.#nope'); } \
               nested() { class D { #y = 4; m(o) { return eval('this.#y + o.#x'); } } return new D().m(this); } }\
             var c = new C(); out.push(c.ok()); \
             try { c.bad(); out.push('no'); } catch (e) { out.push(e.name); } \
             out.push(c.nested()); out.push(ran); \
             try { eval('ran = 2; c.#x'); out.push('no'); } catch (e) { out.push(e.name); } \
             out.push(ran); out.join()",
        )
        .expect("runs");
    assert_eq!(it.to_str(&v).to_string(), "6,SyntaxError,5,0,SyntaxError,0");
}
