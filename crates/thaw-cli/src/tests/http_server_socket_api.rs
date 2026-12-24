// Native server: raw writes on `req.socket`, the `connection` socket, `end(callback)` on an ended response,
// `write(text, encoding)` and `server.close` on a server that is not running.

#[test]
fn socket_writes_end_callbacks_encodings_and_close_errors() {
    let dir = std::env::temp_dir().join(format!("thaw-cli-http_server_socket_api-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let entry = dir.join("main.ts");
    let source = r#"import { createServer, get } from "node:http";
const server = createServer((req, res) => {
  if (req.url === "/raw") {
    req.socket.write("HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\n");
    req.socket.write("hi");
    req.socket.end();
    return;
  }
  res.write("6869", "hex", () => console.log("write cb"));
  res.write("IQ==", "base64");
  res.end(() => console.log("end cb"));
  res.end((error) => console.log("end again", error.code));
});
server.on("connection", (socket) => console.log("connection", socket.remoteAddress !== ""));
server.listen(0, () => {
  const port = server.address()!.port;
  get({ port, path: "/raw", agent: false }, (first) => {
    let raw = "";
    first.on("data", (c) => { raw += c; });
    first.on("end", () => {
      console.log(first.statusCode, raw);
      get({ port, path: "/", agent: false }, (second) => {
        let text = "";
        second.on("data", (c) => { text += c; });
        second.on("end", () => {
          console.log(text);
          server.close((error) => {
            console.log("closed", error === undefined);
            server.close((again) => console.log(again.code));
          });
        });
      });
    });
  });
});
"#;
    std::fs::write(&entry, source).unwrap();
    let output = dir.join("app");
    build(&entry, &output, &[], &[], &[], &dir.join("registry"), &[]).unwrap();
    // Arena stress: the error values handed to queued callbacks must survive the reset between turns.
    let result = Command::new("timeout").arg("60").arg(&output).env("THAW_ARENA_STRESS", "1").output().unwrap();
    assert!(result.status.success(), "{}", String::from_utf8_lossy(&result.stderr));
    // Expected output produced by Node 22 running the same program.
    assert_eq!(
        String::from_utf8_lossy(&result.stdout),
        "connection true\n200 hi\nconnection true\nend again ERR_STREAM_ALREADY_FINISHED\nwrite cb\nend cb\nhi!\nclosed true\nERR_SERVER_NOT_RUNNING\n"
    );
    let _ = std::fs::remove_dir_all(dir);
}
