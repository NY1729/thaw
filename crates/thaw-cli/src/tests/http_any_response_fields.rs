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
// Omitted, `undefined` and `null` arguments of native methods called through an `any` handle reach the native
// method as the absent default (`end`, `writeHead` message); `setHeader` with an undefined value throws like Node.
// Expected output from node 22.
#[test]
fn http_any_response_absent_arguments_match_node() {
    let dir = std::env::temp_dir().join(format!("thaw-cli-http_any_absent_arguments-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let entry = dir.join("main.ts");
    let source = r#"
import http from 'http';
function wrap(f: any): any { return f; }
const show = (label: string, f: () => any) => { try { f(); console.log(label, 'ok'); } catch (e: any) { console.log(label, e.name, e.code); } };
let n = 0;
const server = http.createServer(wrap((req: any, res: any) => {
  const which = n++;
  if (which === 0) { res.end(); }
  else if (which === 1) { res.end(undefined); }
  else if (which === 2) { res.end(null); }
  else if (which === 4) { show('setHeader(a,undefined)', () => res.setHeader('x-a', undefined)); show('setHeader(a)', () => res.setHeader('x-b')); res.end('s'); }
  else if (which === 5) { res.writeHead(201, undefined, { 'x-c': '1' }); res.end('h'); }
  else if (which === 6) { res.writeHead(202); res.end(undefined, undefined); }
  else { res.end('done'); }
}));
server.listen(0, () => {
  const get = (i: number) => new Promise<void>((resolve) => http.get({ port: (server.address() as any).port }, (r: any) => { let b = ''; r.on('data', (c: any) => b += c); r.on('end', () => { console.log('res', i, r.statusCode, r.statusMessage, JSON.stringify(b), r.headers['x-a'], r.headers['x-b'], r.headers['x-c']); resolve(); }); }));
  (async () => { for (let i = 0; i < 8; i++) await get(i); server.close(); })();
});
"#;
    std::fs::write(&entry, source).unwrap();
    let output = dir.join("app");
    build(&entry, &output, &[], &[], &[], &dir.join("registry"), &[]).unwrap();
    let result = Command::new(&output).output().unwrap();
    assert!(result.status.success(), "{}", String::from_utf8_lossy(&result.stderr));
    assert_eq!(
        String::from_utf8_lossy(&result.stdout),
        r#"res 0 200 OK "" undefined undefined undefined
res 1 200 OK "" undefined undefined undefined
res 2 200 OK "" undefined undefined undefined
res 3 200 OK "done" undefined undefined undefined
setHeader(a,undefined) TypeError ERR_HTTP_INVALID_HEADER_VALUE
setHeader(a) TypeError ERR_HTTP_INVALID_HEADER_VALUE
res 4 200 OK "s" undefined undefined undefined
res 5 201 Created "h" undefined undefined 1
res 6 202 Accepted "" undefined undefined undefined
res 7 200 OK "done" undefined undefined undefined
"#
    );
    let _ = std::fs::remove_dir_all(dir);
}
