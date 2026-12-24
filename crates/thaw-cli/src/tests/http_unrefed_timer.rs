// An unref'd timer or immediate still runs while a native `http.Server` alone keeps the process alive.

#[test]
fn unrefed_timers_run_while_only_a_native_server_is_alive() {
    let dir = std::env::temp_dir().join(format!("thaw-cli-http_unrefed_timer-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let entry = dir.join("main.ts");
    let source = r#"import { createServer } from "node:http";
const server = createServer((req, res) => { res.end("ok"); });
server.listen(0, () => {
  setImmediate(() => { console.log("immediate"); }).unref();
  setTimeout(() => { console.log("timeout"); server.close(); }, 20).unref();
});
"#;
    std::fs::write(&entry, source).unwrap();
    let output = dir.join("app");
    build(&entry, &output, &[], &[], &[], &dir.join("registry"), &[]).unwrap();
    let result = Command::new("timeout").arg("20").arg(&output).output().unwrap();
    assert!(result.status.success(), "{}", String::from_utf8_lossy(&result.stderr));
    // Expected output produced by Node 22 running the same program.
    assert_eq!(String::from_utf8_lossy(&result.stdout), "immediate\ntimeout\n");
    let _ = std::fs::remove_dir_all(dir);
}
