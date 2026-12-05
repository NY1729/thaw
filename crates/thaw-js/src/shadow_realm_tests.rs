use super::*;

fn run_loop(src: &str) -> String {
    let mut it = Interp::new();
    it.run(src).expect("script runs");
    it.run_event_loop().expect("loop runs");
    it.out.join("|")
}

// ShadowRealm: primitives and callables cross the boundary, anything else is a TypeError of the caller's realm.
#[test]
fn shadow_realm_evaluate_wraps_callables_and_rejects_objects() {
    assert_eq!(
        run_loop(
            r##"const r = new ShadowRealm();
const f = r.evaluate('(function add(a, b) { return a + b; })');
const cb = r.evaluate('(function (g) { return g(5); })');
const out = [r.evaluate('1 + 1'), f(2, 3), f.name, f.length, Object.getPrototypeOf(f) === Function.prototype, cb(x => x * 2)];
for (const src of ['({})', 'throw 1', 'globalThis']) { try { r.evaluate(src); out.push('no'); } catch (e) { out.push(e.constructor === TypeError); } }
try { r.evaluate('syntax error'); } catch (e) { out.push(e.constructor === SyntaxError); }
console.log(out.join());"##
        ),
        "2,5,add,2,true,10,true,true,true,true"
    );
}
