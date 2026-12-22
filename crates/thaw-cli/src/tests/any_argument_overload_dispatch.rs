// A `Writable` write/end whose second argument is typed `any` must reach the runtime as the value it is: a callback
// (`common.mustCall(...)` style) is not an `encoding` and a string held in `any` is not a callback. Before, the any
// argument was stringified into the first overload's `encoding?: string` and a function threw ERR_UNKNOWN_ENCODING.
// Expected output is from Node 22.

#[test]
fn any_typed_second_argument_of_write_and_end_dispatches_on_its_runtime_type() {
    let dir = std::env::temp_dir().join(format!("thaw-cli-any_overload-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let entry = dir.join("main.ts");
    let source = r#"import { Writable } from "node:stream";
function id(f: any): any { return f; }
function main(): void {
  const seen: string[] = [];
  const w = new Writable({ write(chunk: any, enc: any, cb: any) { seen.push(String(chunk) + ":" + enc); cb(); } });
  const cb: any = id(() => { console.log("cb"); });
  const enc: any = id("hex");
  const none: any = id(undefined);
  w.write("61", enc);
  w.write("b", cb);
  w.write("c", "utf8");
  w.write("d", enc, cb);
  w.write("e", none);
  w.write("f", (e: any) => console.log("arrow cb"));
  w.end("g", cb);
  w.on("finish", () => console.log(seen.join(",")));
}
"#;
    std::fs::write(&entry, source).unwrap();
    let output = dir.join("app");
    build(&entry, &output, &[], &[], &[], &dir.join("registry"), &[]).unwrap();
    let result = Command::new(&output).output().unwrap();
    assert!(result.status.success(), "{}", String::from_utf8_lossy(&result.stderr));
    assert_eq!(
        String::from_utf8_lossy(&result.stdout),
        "cb\ncb\narrow cb\ncb\na:buffer,b:buffer,c:buffer,:buffer,e:buffer,f:buffer,g:buffer\n"
    );
    let _ = std::fs::remove_dir_all(dir);
}
