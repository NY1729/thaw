// Native http records, handlers and write callbacks (Node-verified end-to-end programs).

#[test]
fn hoisted_server_handler_gets_a_typed_response_with_listener_methods() {
    let dir = std::env::temp_dir().join(format!("thaw-cli-hoisted_handler-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let entry = dir.join("main.ts");
    let source = r#"import * as http from "node:http";
function once(fn: any): any { return function (...args: any[]) { return Reflect.apply(fn, undefined, args); }; }
const server: any = http.createServer(handle);
function handle(req: any, res: any): void {
  res.on("close", () => console.log("close"));
  res.on("error", once(() => console.log("never")));
  res.on("finish", once(() => console.log("finish")));
  res.end("ok");
}
function main(): void {
  server.listen(0, () => {
    http.get({ port: server.address().port }, (r: any) => { r.resume(); r.on("end", () => server.close()); });
  });
}
"#;
    std::fs::write(&entry, source).unwrap();
    let output = dir.join("app");
    build(&entry, &output, &[], &[], &[], &dir.join("registry"), &[]).unwrap();
    let result = Command::new(&output).output().unwrap();
    assert!(result.status.success(), "{}", String::from_utf8_lossy(&result.stderr));
    // Expected output produced by Node 22 running the same program.
    assert_eq!(String::from_utf8_lossy(&result.stdout), "finish\nclose\n");
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn native_requests_on_one_keep_alive_connection_share_the_socket_object() {
    let dir = std::env::temp_dir().join(format!("thaw-cli-shared_socket-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let entry = dir.join("main.ts");
    let source = r#"import * as http from "node:http";
let serverSocket: any = null;
const server: any = http.createServer((req: any, res: any) => {
  if (serverSocket) {
    console.log("same socket", req.socket === serverSocket);
  } else {
    serverSocket = req.socket;
  }
  res.end(req.url);
});
const agent: any = new (http as any).Agent({ keepAlive: true, maxSockets: 1 });
function go(n: number): void {
  if (n === 0) {
    server.close();
    agent.destroy();
    return;
  }
  http.get({ port: server.address().port, path: "/" + n, agent }, (r: any) => {
    r.resume();
    r.on("end", () => go(n - 1));
  });
}
function main(): void {
  server.listen(0, () => go(3));
}
"#;
    std::fs::write(&entry, source).unwrap();
    let output = dir.join("app");
    build(&entry, &output, &[], &[], &[], &dir.join("registry"), &[]).unwrap();
    let result = Command::new(&output).output().unwrap();
    assert!(result.status.success(), "{}", String::from_utf8_lossy(&result.stderr));
    // Expected output produced by Node 22 running the same program.
    assert_eq!(String::from_utf8_lossy(&result.stdout), "same socket true\nsame socket true\n");
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn native_write_after_end_hands_its_callback_the_stream_error() {
    let dir = std::env::temp_dir().join(format!("thaw-cli-write_after_end-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let entry = dir.join("main.ts");
    let source = r#"import * as http from "node:http";
const server: any = http.createServer((req: any, res: any) => {
  res.write("hello");
  res.end();
  setImmediate(() => {
    res.write("world", (err: any) => {
      console.log("write cb", err && err.code, err && err.name);
      server.close();
    });
  });
});
function main(): void {
  server.listen(0, () => {
    http.get({ port: server.address().port }, (r: any) => { r.resume(); });
  });
}
"#;
    std::fs::write(&entry, source).unwrap();
    let output = dir.join("app");
    build(&entry, &output, &[], &[], &[], &dir.join("registry"), &[]).unwrap();
    let result = Command::new(&output).output().unwrap();
    assert!(result.status.success(), "{}", String::from_utf8_lossy(&result.stderr));
    // Expected output produced by Node 22 running the same program.
    assert_eq!(String::from_utf8_lossy(&result.stdout), "write cb ERR_STREAM_WRITE_AFTER_END Error\n");
    let _ = std::fs::remove_dir_all(dir);
}
