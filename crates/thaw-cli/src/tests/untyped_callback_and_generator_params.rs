// Untyped higher-order functions: a callback parameter called with native values, and generators (sync and async)
// that take an untyped source and callback. Expected output was produced by Node 22 running the same program.
#[test]
fn untyped_callback_and_generator_parameters() {
    let source = r#"function apply(fn, v) { return fn(v); }
console.log(apply((x) => x * 2, 3));
function mapa(src, fn) { const o = []; for (const x of src) o.push(fn(x)); return o; }
console.log(mapa([1, 2, 3], (x) => x + 1));
function* map(src, fn) { for (const x of src) yield fn(x); }
function* nums(n) { for (let i = 1; i <= n; i++) yield i; }
console.log([...map(nums(3), (x) => x * 2)]);
async function* anums(n) { for (let i = 1; i <= n; i++) yield i; }
async function* amap(src, fn) { for await (const x of src) yield await fn(x); }
async function* pairs(src) { for await (const x of src) { yield x; yield x * 10; } }
const a = []; for await (const v of amap(anums(3), async (x) => x * x)) a.push(v); console.log(a);
const b = []; for await (const v of pairs(anums(2))) b.push(v); console.log(b);
"#;
    assert_eq!(
        build_and_run_js("untyped_callback_generator", "main.mjs", source, None),
        "6\n[ 2, 3, 4 ]\n[ 2, 4, 6 ]\n[ 1, 4, 9 ]\n[ 1, 10, 2, 20 ]\n"
    );
}
