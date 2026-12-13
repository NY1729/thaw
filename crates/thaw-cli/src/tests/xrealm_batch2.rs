fn xrealm_batch2_run(name: &str, source: &str) -> String {
    let dir = std::env::temp_dir().join(format!("thaw-cli-xrealm_batch2_{name}-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let entry = dir.join("main.ts");
    std::fs::write(&entry, source).unwrap();
    let output = dir.join("app");
    build(&entry, &output, &[], &[], &[], &dir.join("registry"), &[]).unwrap();
    let result = Command::new(&output).output().unwrap();
    assert!(result.status.success(), "{}", String::from_utf8_lossy(&result.stderr));
    let _ = std::fs::remove_dir_all(dir);
    String::from_utf8_lossy(&result.stdout).into_owned()
}

#[test]
fn http_response_write_rejects_non_chunks_like_node() {
    let source = r#"import * as http from 'node:http';
const srv = http.createServer((req: any, res: any) => {
  const out: string[] = [];
  for (const v of [undefined, null, 5, {}]) {
    try { res.write(v as any); out.push('ok'); } catch (e: any) { out.push(e.name + ' ' + e.code); }
  }
  res.end(out.join('|'));
});
srv.listen(0, () => {
  const port = (srv.address() as any).port;
  http.get({ port }, (r: any) => { let b = ''; r.on('data', (c: any) => b += c); r.on('end', () => { console.log(b); srv.close(); }); });
});
"#;
    // Expected output produced by Node 22 running the same program.
    assert_eq!(
        xrealm_batch2_run("write_chunks", source),
        "TypeError ERR_INVALID_ARG_TYPE|TypeError ERR_STREAM_NULL_VALUES|TypeError ERR_INVALID_ARG_TYPE|TypeError ERR_INVALID_ARG_TYPE\n"
    );
}

#[test]
fn http_response_send_date_and_should_keep_alive_match_node() {
    let read = r#"import * as http from 'node:http';
const srv = http.createServer((req: any, res: any) => {
  res.end('sendDate=' + res.sendDate + '|ska=' + res.shouldKeepAlive);
});
srv.listen(0, () => {
  const port = (srv.address() as any).port;
  http.get({ port }, (r: any) => { let b = ''; r.on('data', (c: any) => b += c); r.on('end', () => { console.log(b); srv.close(); }); });
});
"#;
    let omit = r#"import * as http from 'node:http';
const srv = http.createServer((req, res) => {
  res.sendDate = false;
  res.end('x');
});
srv.listen(0, () => {
  const port = (srv.address() as any).port;
  http.get({ port }, (r: any) => { console.log('date header', r.headers.date); r.resume(); r.on('end', () => srv.close()); });
});
"#;
    // Expected output produced by Node 22 running the same programs.
    assert_eq!(xrealm_batch2_run("send_date_read", read), "sendDate=true|ska=true\n");
    assert_eq!(xrealm_batch2_run("send_date_off", omit), "date header undefined\n");
}

#[test]
fn http_plain_socket_encrypted_and_early_hints_match_node() {
    let source = r#"import * as http from 'node:http';
const srv = http.createServer((req: any, res: any) => {
  let early = '';
  try { res.writeEarlyHints({ link: 5 }); early = 'ok'; } catch (e: any) { early = e.name + ' ' + e.code; }
  res.end('enc=' + req.socket.encrypted + '|' + typeof req.socket.encrypted + '|res=' + typeof res.socket.encrypted + '|' + early);
});
srv.listen(0, () => {
  const port = (srv.address() as any).port;
  http.get({ port }, (r: any) => { let b = ''; r.on('data', (c: any) => b += c); r.on('end', () => { console.log(b); srv.close(); }); });
});
"#;
    // Expected output produced by Node 22 running the same program.
    assert_eq!(
        xrealm_batch2_run("socket_encrypted", source),
        "enc=undefined|undefined|res=undefined|TypeError ERR_INVALID_ARG_VALUE\n"
    );
}

#[test]
fn transferred_array_buffers_are_detached_like_node() {
    let clone = r#"const ab = new ArrayBuffer(8);
const u = new Uint8Array(ab);
const c = structuredClone(ab, { transfer: [ab] });
console.log(ab.byteLength, (ab as any).detached, c.byteLength, u.length, u.byteLength, u[0]);
"#;
    let post = r#"const { port1, port2 } = new MessageChannel();
const ab3 = new ArrayBuffer(16);
port1.postMessage(ab3, [ab3]);
console.log(ab3.byteLength, (ab3 as any).detached);
port2.on('message', (m: any) => { console.log('got', m.byteLength); port1.close(); });
"#;
    // Expected output produced by Node 22 running the same programs.
    assert_eq!(xrealm_batch2_run("transfer_clone", clone), "0 true 8 0 0 undefined\n");
    assert_eq!(xrealm_batch2_run("transfer_post", post), "0 true\ngot 16\n");
}
