// A native promise stored in an `any` slot is a real JavaScript promise: thenable, awaitable, and it
// rejects with its error. Expected output was produced by Node 22 running the same program.
#[test]
fn native_promises_can_be_stored_in_any_values() {
    let source = r#"const later = async (v) => { await null; return v; };
const fail = async () => { throw new TypeError('bad'); };
const quiet = async () => {};
const o = JSON.parse('{}');
o.p = later({ v: 1 });
console.log(typeof o.p, typeof o.p.then, await o.p);
const box = JSON.parse('[]');
box.push(later('s'), later(2), quiet());
console.log(await box[0], await box[1], await box[2]);
const list = JSON.parse('[]');
const holder = { q: fail(), n: 1 };
list.push(holder);
try { await list[0].q; } catch (e) { console.log(e.name, e.message, e instanceof TypeError); }
for (let i = 0; i < 2000; i++) { o.q = later(i); }
console.log(await o.q);
"#;
    assert_eq!(
        build_and_run_js("promise_in_any", "main.mjs", source, None),
        "object function { v: 1 }\ns 2 undefined\nTypeError bad true\n1999\n"
    );
}
