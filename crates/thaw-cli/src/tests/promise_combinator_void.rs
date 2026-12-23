// A `void` promise is an ordinary input of every Promise combinator and fulfils with `undefined`.
// Expected output was produced by Node 22 running the same program.
#[test]
fn promise_combinators_accept_void_promises() {
    let source = r#"const order = [];
const quiet = async (tag) => { await null; order.push(tag); };
const one = async () => 1;
function declared() {}
async function named() { declared(); }
console.log(await Promise.all([quiet("a"), one(), named()]));
console.log(await Promise.all([quiet("b"), quiet("c")]));
console.log(await Promise.allSettled([quiet("d"), one()]));
console.log(await Promise.race([quiet("e"), quiet("f")]), await Promise.any([quiet("g")]));
const joined = await Promise.all([named(), one()]);
console.log(joined[0] === undefined, joined[1], order);
"#;
    assert_eq!(
        build_and_run_js("promise_combinator_void", "main.mjs", source, None),
        "[ undefined, 1, undefined ]\n[ undefined, undefined ]\n[\n  { status: 'fulfilled', value: undefined },\n  \
{ status: 'fulfilled', value: 1 }\n]\nundefined undefined\ntrue 1 [\n  'a', 'b', 'c',\n  'd', 'e', 'f',\n  'g'\n]\n"
    );
}
