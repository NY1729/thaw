// A compiled sync or async generator handed to a thaw-js API (`Readable.from`) is seen as an iterable, and an async
// generator is its own `[Symbol.asyncIterator]()`. Expected output was produced by Node 22 running the same program.
#[test]
fn generators_cross_into_thaw_js_as_iterables() {
    let source = r#"import { Readable } from 'node:stream';
function* sync(n) { for (let i = 1; i <= n; i++) { yield i; } }
async function* numbers(n) { for (let i = 1; i <= n; i++) { yield i; } }
const a = [];
for await (const x of Readable.from(sync(3))) a.push(x);
console.log(a);
const b = [];
for await (const x of Readable.from(numbers(3))) b.push(x);
console.log(b);
const it = numbers(2)[Symbol.asyncIterator]();
console.log(await it.next(), await it.next(), await it.next());
"#;
    assert_eq!(
        build_and_run_js("generator_dynamic_iterable", "main.mjs", source, None),
        "[ 1, 2, 3 ]\n[ 1, 2, 3 ]\n{ value: 1, done: false } { value: 2, done: false } { value: undefined, done: true }\n"
    );
}
