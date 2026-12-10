// A native server raises 'connection' per accepted socket, and request.setEncoding chains.

#[test]
fn server_connection_event_and_request_set_encoding() {
    let dir = std::env::temp_dir().join(format!("thaw-cli-server_connection_event-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let entry = dir.join("main.ts");
    let source = r#"import * as http from "node:http";
import { connect } from "node:net";
const mc: any = (f: any) => f;
const server = http.createServer((req, res) => {
  let body = "";
  req.setEncoding("utf-8");
  req.on("data", (c: any) => { body += c; });
  req.on("end", () => { res.end(body); });
});
server.on("connection", mc(() => { console.log("connection"); }));
server.listen(0, mc(() => {
  const client = connect((server.address() as any).port);
  let response = "";
  client.setEncoding("utf8");
  client.on("data", (c: any) => { response += c; });
  client.on("close", () => { console.log(response.endsWith("abc")); server.close(); });
  client.write("POST / HTTP/1.1\r\nHost: x\r\nContent-Length: 3\r\nConnection: close\r\n\r\nabc");
}));
"#;
    std::fs::write(&entry, source).unwrap();
    let output = dir.join("app");
    build(&entry, &output, &[], &[], &[], &dir.join("registry"), &[]).unwrap();
    let result = Command::new(&output).output().unwrap();
    assert!(result.status.success(), "{}", String::from_utf8_lossy(&result.stderr));
    // Expected output produced by Node 22 running the same program.
    assert_eq!(String::from_utf8_lossy(&result.stdout), "connection\ntrue\n");
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn server_answers_a_stalled_request_body_with_408_after_dispatch() {
    let dir = std::env::temp_dir().join(format!("thaw-cli-server_stalled_body-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let entry = dir.join("main.ts");
    let source = r#"import { createServer } from 'http';
import { connect } from 'net';
const mc: any = (f: any) => f;
const server = createServer({ headersTimeout: 0, requestTimeout: 300, keepAliveTimeout: 0, connectionsCheckingInterval: 100 }, mc((req: any, res: any) => {
  let body = '';
  req.setEncoding('utf-8');
  req.on('data', (c: any) => { body += c; });
  req.on('end', () => { res.writeHead(200, { 'Content-Type': 'text/plain' }); res.write(body); res.end(); });
}));
server.listen(0, mc(() => {
  const client = connect((server.address() as any).port);
  let response = '';
  client.setEncoding('utf8');
  client.on('data', (c: any) => { response += c; });
  client.on('error', () => {});
  client.on('close', () => { console.log(JSON.stringify(response)); server.close(); });
  client.resume();
  client.write('POST / HTTP/1.1\r\nHost: example.com\r\nContent-Length: 20\r\nConnection: close\r\n\r\n');
  setTimeout(() => { client.write('12345678901234567890\r\n\r\n'); }, 1500).unref();
}));
"#;
    std::fs::write(&entry, source).unwrap();
    let output = dir.join("app");
    build(&entry, &output, &[], &[], &[], &dir.join("registry"), &[]).unwrap();
    let result = Command::new(&output).output().unwrap();
    assert!(result.status.success(), "{}", String::from_utf8_lossy(&result.stderr));
    // Expected output produced by Node 22 running the same program.
    assert_eq!(
        String::from_utf8_lossy(&result.stdout),
        "\"HTTP/1.1 408 Request Timeout\\r\\nConnection: close\\r\\n\\r\\n\"\n"
    );
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn server_answers_a_stalled_pipelined_request_with_408() {
    let dir = std::env::temp_dir().join(format!("thaw-cli-server_pipelined_408-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let entry = dir.join("main.ts");
    let source = r#"import { createServer } from 'http';
import { connect } from 'net';
const mc: any = (f: any) => f;
const server = createServer({ headersTimeout: 0, requestTimeout: 300, keepAliveTimeout: 0, connectionsCheckingInterval: 100 }, mc((req: any, res: any) => {
  res.writeHead(200, { 'Content-Type': 'text/plain' });
  res.end();
}));
server.listen(0, mc(() => {
  const client = connect((server.address() as any).port);
  let response = '';
  client.setEncoding('utf8');
  client.on('data', (c: any) => { response += c; });
  client.on('error', () => {});
  client.on('close', () => { console.log(JSON.stringify(response.replace(/Date: [^\r]*\r\n/g, ''))); server.close(); });
  client.resume();
  client.write('GET / HTTP/1.1\r\nHost: localhost\r\nConnection: keep-alive\r\n\r\n' + 'GET / HTTP/1.1\r\nHost: localhost\r\nConnection: ');
  setTimeout(() => { client.write('close\r\n\r\n'); }, 1500).unref();
}));
"#;
    std::fs::write(&entry, source).unwrap();
    let output = dir.join("app");
    build(&entry, &output, &[], &[], &[], &dir.join("registry"), &[]).unwrap();
    let result = Command::new(&output).output().unwrap();
    assert!(result.status.success(), "{}", String::from_utf8_lossy(&result.stderr));
    // Expected output produced by Node 22 running the same program.
    assert_eq!(String::from_utf8_lossy(&result.stdout), "\"HTTP/1.1 200 OK\\r\\nContent-Type: text/plain\\r\\nConnection: keep-alive\\r\\nTransfer-Encoding: chunked\\r\\n\\r\\n0\\r\\n\\r\\nHTTP/1.1 408 Request Timeout\\r\\nConnection: close\\r\\n\\r\\n\"\n");
    let _ = std::fs::remove_dir_all(dir);
}
