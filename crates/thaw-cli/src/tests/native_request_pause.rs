// request.pause() holds the body until resume().

#[test]
fn native_request_pause_holds_the_body_until_resume() {
    let dir = std::env::temp_dir().join(format!("thaw-cli-request_pause-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let entry = dir.join("main.ts");
    let source = r#"import * as http from "node:http";
function main(): void {
  let result = "";
  const server: any = http.createServer((req: any, res: any) => {
    req.pause();
    setTimeout(() => {
      req.resume();
      req.setEncoding("utf8");
      req.on("data", (chunk: any) => { result += chunk; });
      req.on("end", () => { console.log("body", result); res.end("done"); server.close(); });
    }, 50);
  });
  server.listen(0, () => {
    const request: any = http.request({ port: server.address().port, method: "POST" }, (res: any) => { res.resume(); });
    request.end("late listeners");
  });
}
"#;
    std::fs::write(&entry, source).unwrap();
    let output = dir.join("app");
    build(&entry, &output, &[], &[], &[], &dir.join("registry"), &[]).unwrap();
    let result = Command::new(&output).output().unwrap();
    assert!(result.status.success(), "{}", String::from_utf8_lossy(&result.stderr));
    // Expected output produced by Node 22 running the same program.
    assert_eq!(String::from_utf8_lossy(&result.stdout), "body late listeners\n");
    let _ = std::fs::remove_dir_all(dir);
}
