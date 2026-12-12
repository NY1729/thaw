// A native `ServerResponse` handed to an `any`-typed handler: writes reach the native record
// (`strictContentLength`, `statusCode`) and reads see native mutations. Expected output from node 22.
#[test]
fn http_any_response_fields_match_node() {
    let dir = std::env::temp_dir().join(format!("thaw-cli-http_any_response_fields-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let entry = dir.join("main.ts");
    let source = r#"
import http from 'http';
let n = 0;
function wrap(f: any): any { return f; }
const server = http.createServer(wrap((req: any, res: any) => {
  const which = n++;
  if (which === 0) {
    res.strictContentLength = true;
    res.setHeader('Content-Length', 5);
    res.write('hello');
    try { res.write('a'); console.log('more no throw'); } catch (e: any) { console.log('more', e.code); }
    console.log('read strict', res.strictContentLength);
    res.statusCode = 200;
    res.end();
  } else if (which === 1) {
    res.statusCode = 404;
    console.log('status readback', res.statusCode);
    res.end('x');
  } else {
    console.log('headersSent before', res.headersSent);
    res.end('z');
    console.log('headersSent after', res.headersSent, res.writableEnded, res.statusCode, res.finished);
  }
}));
server.listen(0, () => {
  const get = (i: number) => new Promise<void>((resolve) => http.get({ port: (server.address() as any).port }, (r: any) => { let b = ''; r.on('data', (c: any) => b += c); r.on('end', () => { console.log('status', i, r.statusCode, JSON.stringify(b)); resolve(); }); }));
  (async () => { for (let i = 0; i < 3; i++) await get(i); server.close(); })();
});
"#;
    std::fs::write(&entry, source).unwrap();
    let output = dir.join("app");
    build(&entry, &output, &[], &[], &[], &dir.join("registry"), &[]).unwrap();
    let result = Command::new(&output).output().unwrap();
    assert!(result.status.success(), "{}", String::from_utf8_lossy(&result.stderr));
    assert_eq!(
        String::from_utf8_lossy(&result.stdout),
        r#"more ERR_HTTP_CONTENT_LENGTH_MISMATCH
read strict true
status 0 200 "hello"
status readback 404
status 1 404 "x"
headersSent before false
headersSent after true true 200 true
status 2 200 "z"
"#
    );
    let _ = std::fs::remove_dir_all(dir);
}
