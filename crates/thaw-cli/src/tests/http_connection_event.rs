// A native server raises 'connection' per accepted socket, and a dynamically typed request supports setEncoding.

#[test]
fn server_connection_event_and_request_set_encoding_on_a_dynamic_request() {
    let dir = std::env::temp_dir().join(format!("thaw-cli-server_connection_event-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let entry = dir.join("main.ts");
    let source = r#"import * as http from "node:http";
import { connect } from "node:net";
const mc: any = (f: any) => f;
const server = http.createServer(mc((req: any, res: any) => {
  let body = "";
  req.setEncoding("utf-8");
  req.on("data", (c: any) => { body += c; });
  req.on("end", () => { res.end(body); });
}));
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
