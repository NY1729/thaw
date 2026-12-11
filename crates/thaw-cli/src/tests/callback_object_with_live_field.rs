
#[test]
fn object_literal_in_a_thaw_js_callback_prints_live_fields_as_values() {
    // The callback is a closure argument of a thaw-js call; its body is not itself call arguments, so a live
    // `res.statusCode` stored in an object literal reads as its value, not as a handle marker.
    let source = r#"import http from 'node:http';
const server = http.createServer((req, res) => { res.statusCode = 201; res.end('hi'); });
await new Promise((r) => server.listen(0, '127.0.0.1', r));
const port = server.address().port;
const out = await new Promise((resolve) => {
  http.get({ host: '127.0.0.1', port, path: '/' }, (res) => {
    console.log(res.statusCode, typeof res.statusCode);
    console.log({ status: res.statusCode, h: res.headers['content-length'] });
    resolve({ status: res.statusCode });
  });
});
console.log(out);
server.close();
"#;
    assert_eq!(
        build_and_run_js("callback_live_field", "main.mjs", source, None),
        "201 number\n{ status: 201, h: '2' }\n{ status: 201 }\n"
    );
}
