// node:stream destroy(stream, error) utility (Node-verified end-to-end program).

#[test]
fn stream_destroy_utility_destroys_readables_and_writables() {
    let dir = std::env::temp_dir().join(format!("thaw-cli-stream_destroy-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let entry = dir.join("main.ts");
    let source = r#"import { Readable, Writable, destroy } from "node:stream";
function main(): void {
  const r = new Readable({ read() {} });
  destroy(r);
  console.log(r.destroyed);
  r.on("error", (err: any) => console.log("r error", err.name, err.code));
  r.on("close", () => console.log("r close"));
  const w = new Writable({ write() {} });
  destroy(w, new Error("asd"));
  console.log(w.destroyed);
  w.on("error", (err: any) => console.log("w error", err.message));
  w.on("close", () => console.log("w close"));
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
        "true\ntrue\nr error AbortError ABORT_ERR\nr close\nw error asd\nw close\n"
    );
    let _ = std::fs::remove_dir_all(dir);
}
