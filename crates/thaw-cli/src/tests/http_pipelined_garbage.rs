// A keep-alive request followed by bytes that cannot start a request: the server answers 400 and closes.

#[test]
fn bytes_after_a_pending_request_that_cannot_start_a_request_get_a_400() {
    let dir = std::env::temp_dir().join(format!("thaw-cli-pipelined_garbage-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let entry = dir.join("main.ts");
    let source = r#"import * as http from "node:http";
import * as net from "node:net";
const server: any = http.createServer((req: any, res: any) => {
  console.log("handler", req.url, JSON.stringify(req.headers));
});
function main(): void {
  server.listen(0, () => {
    const c: any = net.createConnection(server.address().port);
    let received = "";
    c.on("connect", () => {
      c.write("GET /blah HTTP/1.1\r\nHost: example.org:443\r\nCookie:\r\nOrigin: http://example.org\r\n\r\n\r\nhello world");
    });
    c.on("data", (data: any) => { received += data.toString(); });
    c.on("end", () => {
      console.log(JSON.stringify(received));
      c.end();
    });
    c.on("close", () => server.close());
  });
}
"#;
    std::fs::write(&entry, source).unwrap();
    let output = dir.join("app");
    build(&entry, &output, &[], &[], &[], &dir.join("registry"), &[]).unwrap();
    let result = Command::new(&output).output().unwrap();
    assert!(result.status.success(), "{}", String::from_utf8_lossy(&result.stderr));
    // Expected output produced by Node 22 running the same program.
    assert_eq!(
        String::from_utf8_lossy(&result.stdout),
        "handler /blah {\"host\":\"example.org:443\",\"cookie\":\"\",\"origin\":\"http://example.org\"}\n\"HTTP/1.1 400 Bad Request\\r\\nConnection: close\\r\\n\\r\\n\"\n"
    );
    let _ = std::fs::remove_dir_all(dir);
}
