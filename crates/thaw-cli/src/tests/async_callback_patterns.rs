// Async callbacks whose parameters are typed by the call site may destructure and default them, like
// synchronous ones. Expected output was produced by Node 22 running the same program.
#[test]
fn contextual_async_callbacks_accept_destructuring_parameters() {
    let source = r#"const run = (cb) => cb([1, 2], { s: 'x', t: { u: 3 } });
console.log(await run(async ([a, b], { s, t: { u } }) => `${a}${b}${s}${u}`));
console.log(await run(async ([a, ...rest] = [], { missing = 'd', ...other }) => [a, rest, missing, Object.keys(other)]));
console.log(await Promise.all([[1, 'a'], [2, 'b']].map(async ([n, c]) => n + c)));
console.log(await Promise.all([{ id: 1 }, { id: 2 }].map(async ({ id }, index) => id + index)));
const call = (cb) => cb(undefined);
console.log(await call(async ({ z } = { z: 9 }) => z));
const f = async function ([x]) { return x; };
console.log(await f([4]));
"#;
    assert_eq!(
        build_and_run_js("async_callback_patterns", "main.mjs", source, None),
        "12x3\n[ 1, [ 2 ], 'd', [ 's', 't' ] ]\n[ '1a', '2b' ]\n[ 1, 3 ]\n9\n4\n"
    );
}
