
#[test]
fn top_level_await_fetch_is_a_live_response() {
    // Node prints `200 { a: 1 }` then `application/json 7`: a module-level `const f = await fetch(..)` is the
    // realm's Response, as it is inside a function.
    let source = r#"import http from 'node:http';
const s = http.createServer((q, res) => { res.setHeader('content-type', 'application/json'); res.end('{"a":1}'); });
const port = await new Promise((r) => s.listen(0, () => r(s.address().port)));
const f = await fetch(`http://127.0.0.1:${port}/`);
console.log(f.status, await f.json());
const g = await fetch(`http://127.0.0.1:${port}/`);
console.log(g.headers.get('content-type'), (await g.text()).length);
s.close();
"#;
    assert_eq!(
        build_and_run_js("top_level_fetch", "main.mjs", source, None),
        "200 { a: 1 }\napplication/json 7\n"
    );
}
