// `createServer(options, listener)` keeps its timeout options even when the program also uses a dynamically typed
// socket (the server is then a dynamic value, a snapshot of the native record).

#[test]
fn create_server_options_survive_a_dynamic_socket_in_the_program() {
    let dir = std::env::temp_dir().join(format!("thaw-cli-server_options_dynamic-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let entry = dir.join("main.ts");
    let source = r#"import * as http from "node:http";
import { connect } from "node:net";
const s: any = http.createServer({ headersTimeout: 2000, requestTimeout: 0, keepAliveTimeout: 7 }, (q: any, r: any) => r.end("x"));
console.log(s.headersTimeout, s.requestTimeout, s.keepAliveTimeout);
const t: any = http.createServer({ requestTimeout: 5000 }, (q: any, r: any) => r.end("x"));
console.log(t.headersTimeout, t.requestTimeout, t.keepAliveTimeout);
function main(): void {
  const c: any = connect(1);
  c.on("error", () => {});
}
"#;
    std::fs::write(&entry, source).unwrap();
    let output = dir.join("app");
    build(&entry, &output, &[], &[], &[], &dir.join("registry"), &[]).unwrap();
    let result = Command::new(&output).output().unwrap();
    assert!(result.status.success(), "{}", String::from_utf8_lossy(&result.stderr));
    // Expected output produced by Node 22 running the same program.
    assert_eq!(String::from_utf8_lossy(&result.stdout), "2000 0 7\n5000 5000 5000\n");
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn create_server_ignores_arguments_after_a_listener_function() {
    let dir = std::env::temp_dir().join(format!("thaw-cli-server_extra_arg-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let entry = dir.join("main.ts");
    let source = r#"import * as http from "node:http";
const count = 3;
const s: any = http.createServer((q: any, r: any) => r.end("x"), 1);
const t: any = http.createServer((q: any, r: any) => r.end("y"), { keepAliveTimeout: 1 });
const u: any = http.createServer((q: any, r: any) => r.end("z"), count);
function main(): void {
  s.listen(0, () => {
    http.get({ port: s.address().port }, (r: any) => {
      let body = "";
      r.on("data", (d: any) => { body += d; });
      r.on("end", () => {
        console.log(body, t.keepAliveTimeout, u.keepAliveTimeout);
        s.close();
      });
    });
  });
}
"#;
    std::fs::write(&entry, source).unwrap();
    let output = dir.join("app");
    build(&entry, &output, &[], &[], &[], &dir.join("registry"), &[]).unwrap();
    let result = Command::new(&output).output().unwrap();
    assert!(result.status.success(), "{}", String::from_utf8_lossy(&result.stderr));
    // Expected output produced by Node 22 running the same program.
    assert_eq!(String::from_utf8_lossy(&result.stdout), "x 5000 5000\n");
    let _ = std::fs::remove_dir_all(dir);
}
