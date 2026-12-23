fn build_and_run_listen_callback_program(name: &str, source: &str) -> String {
    let dir = std::env::temp_dir().join(format!("thaw-cli-{name}-{}", std::process::id()));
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

// `server.listen(callback)` is Node's port-less form: an ephemeral port and the callback on 'listening'.
#[test]
fn http_server_listen_with_only_a_callback_binds_an_ephemeral_port() {
    let source = r#"import * as http from 'node:http';
const first = http.createServer((req, res) => res.end('ok'));
const second = http.createServer((req, res) => res.end('ok'));
function ready() {
  const address = second.address();
  console.log('named', address !== null && address.port > 0);
  second.close();
}
first.listen(() => {
  const address = first.address();
  console.log('inline', address !== null && address.port > 0);
  first.close();
  second.listen(ready);
});
"#;
    let output = build_and_run_listen_callback_program("listen_callback_only", source);
    assert_eq!(output, "inline true\nnamed true\n");
}
