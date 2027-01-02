//! Subclasses handed to `http.createServer` are built by the JS server: their AOT constructors must run.

use std::process::Command;

#[test]
fn server_builds_the_message_subclasses_it_is_given() {
    let dir = std::env::temp_dir().join(format!("thaw-cli-http-classes-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(
        dir.join("main.js"),
        r#"import http from 'http';
class Request extends http.IncomingMessage {
  agent() { return this.headers['user-agent']; }
}
class Response extends http.ServerResponse {
  constructor(request) { super(request); request.marked = 'own'; }
  status(code) { return this.writeHead(code, { 'Content-Type': 'text/plain' }); }
}
const server = http.createServer({ IncomingMessage: Request, ServerResponse: Response }, function (req, res) {
  console.log(req.agent(), req.marked, res.req === req, req instanceof Request, res instanceof Response);
  res.status(201);
  res.end();
});
server.listen();
server.on('listening', function () {
  http.get({ port: this.address().port, headers: { 'User-Agent': 'thaw' } }, (res) => {
    console.log(res.statusCode);
    res.on('end', () => server.close());
    res.resume();
  });
});
"#,
    )
    .unwrap();
    let app = dir.join("app");
    let build = Command::new(env!("CARGO_BIN_EXE_thaw"))
        .args(["build", "main.js", "-o"])
        .arg(&app)
        .current_dir(&dir)
        .env_remove("THAW_ENGINE")
        .output()
        .unwrap();
    assert!(
        build.status.success(),
        "{}",
        String::from_utf8_lossy(&build.stderr)
    );
    let run = Command::new(&app).current_dir(&dir).output().unwrap();
    assert!(
        run.status.success(),
        "{}",
        String::from_utf8_lossy(&run.stderr)
    );
    assert_eq!(
        String::from_utf8_lossy(&run.stdout),
        "thaw own true true true\n201\n"
    );
    let _ = std::fs::remove_dir_all(dir);
}
