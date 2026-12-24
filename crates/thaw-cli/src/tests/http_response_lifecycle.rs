// Native server: `res.flushHeaders()` sends the head at once, and a request body the handler never read is
// drained before the connection is reused (closing it would reset a client that is still sending).

#[test]
fn flush_headers_and_unread_chunked_body() {
    let dir = std::env::temp_dir().join(format!("thaw-cli-http_response_lifecycle-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let entry = dir.join("main.ts");
    let source = r#"import { createServer, get } from "node:http";
import { connect } from "node:net";
const mc: any = (f: any) => f;
let late = false;
const server = createServer(mc((req: any, res: any) => {
  if (req.url === "/flush") {
    res.setHeader("foo", "bar");
    res.flushHeaders();
    setTimeout(() => { late = true; res.end("x"); }, 300);
    return;
  }
  res.end("hi");
}));
server.listen(0, mc(() => {
  const port = (server.address() as any).port;
  get({ port, path: "/flush" }, mc((response: any) => {
    console.log(response.headers.foo, late);
    response.resume();
    response.on("end", () => {
      const client = connect(port, "127.0.0.1");
      let got = "";
      client.on("data", (c: any) => { got += c.toString(); });
      client.on("error", (e: any) => console.log("error", e.code));
      client.on("close", () => { console.log(got.split("HTTP/1.1 200").length - 1); server.close(); });
      client.write("POST / HTTP/1.1\r\nHost: a\r\nTransfer-Encoding: chunked\r\n\r\n5\r\nhello\r\n");
      setTimeout(() => {
        client.write("100000\r\n" + "x".repeat(0x100000) + "\r\n0\r\n\r\nGET / HTTP/1.1\r\nHost: a\r\nConnection: close\r\n\r\n");
      }, 50);
    });
  }));
}));
"#;
    std::fs::write(&entry, source).unwrap();
    let output = dir.join("app");
    build(&entry, &output, &[], &[], &[], &dir.join("registry"), &[]).unwrap();
    let result = Command::new("timeout").arg("20").arg(&output).output().unwrap();
    assert!(result.status.success(), "{}", String::from_utf8_lossy(&result.stderr));
    // Expected output produced by Node 22 running the same program.
    assert_eq!(String::from_utf8_lossy(&result.stdout), "bar false\n2\n");
    let _ = std::fs::remove_dir_all(dir);
}
