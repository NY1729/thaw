// A binding used inside a closure in its own initializer (`const rs = new Readable({ read: () => rs.push(..) })`),
// a global read by an earlier top-level closure, and a recursive named function expression used as a callback.

#[test]
fn constructor_options_callback_reads_its_own_binding() {
    let dir = std::env::temp_dir().join(format!("thaw-cli-constructor_options_callback_reads_its_own_binding-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let entry = dir.join("main.ts");
    let source = r#"import { Readable } from "node:stream";
{
  let ticks = 2;
  const rs = new Readable({
    objectMode: true,
    read: () => {
      if (ticks-- > 0) {
        process.nextTick(() => rs.push({}));
        return;
      }
      rs.push(null);
    },
  });
  let count = 0;
  rs.on("data", () => { count++; });
  rs.on("end", () => { console.log("end", count); });
}
"#;
    std::fs::write(&entry, source).unwrap();
    let output = dir.join("app");
    build(&entry, &output, &[], &[], &[], &dir.join("registry"), &[]).unwrap();
    let result = Command::new(&output).output().unwrap();
    assert!(result.status.success(), "{}", String::from_utf8_lossy(&result.stderr));
    // Expected output produced by Node 22 running the same program.
    assert_eq!(String::from_utf8_lossy(&result.stdout), "end 2\n");
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn top_level_closure_reads_a_later_global() {
    let dir = std::env::temp_dir().join(format!("thaw-cli-top_level_closure_reads_a_later_global-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let entry = dir.join("main.ts");
    let source = r#"setImmediate(() => { clearImmediate(b); console.log("a ran"); });
const b = setImmediate(() => console.log("b must not run"));
"#;
    std::fs::write(&entry, source).unwrap();
    let output = dir.join("app");
    build(&entry, &output, &[], &[], &[], &dir.join("registry"), &[]).unwrap();
    let result = Command::new(&output).output().unwrap();
    assert!(result.status.success(), "{}", String::from_utf8_lossy(&result.stderr));
    // Expected output produced by Node 22 running the same program.
    assert_eq!(String::from_utf8_lossy(&result.stdout), "a ran\n");
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn recursive_named_function_expression_as_callback() {
    let dir = std::env::temp_dir().join(format!("thaw-cli-recursive_named_function_expression_as_callback-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let entry = dir.join("main.js");
    let source = r#"let n = 0;
setTimeout(function again() {
  n++;
  if (n < 3) setTimeout(again, 1); else console.log("done", n);
}, 1);
"#;
    std::fs::write(&entry, source).unwrap();
    let output = dir.join("app");
    build(&entry, &output, &[], &[], &[], &dir.join("registry"), &[]).unwrap();
    let result = Command::new(&output).output().unwrap();
    assert!(result.status.success(), "{}", String::from_utf8_lossy(&result.stderr));
    // Expected output produced by Node 22 running the same program.
    assert_eq!(String::from_utf8_lossy(&result.stdout), "done 3\n");
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn chained_call_initializer_whose_callback_reads_its_own_binding() {
    let dir = std::env::temp_dir().join(format!("thaw-cli-chained_self_binding-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let entry = dir.join("main.ts");
    let source = r#"import * as http from "node:http";
const server = http.createServer((q, r) => { r.end("x"); });
server.listen(0, () => {
  const port = (server.address() as any).port;
  const req = http
    .request({ port }, (res) => {
      console.log("status", res.statusCode, typeof req.destroyed);
      res.resume();
      res.on("end", () => { server.close(); });
    })
    .on("error", () => {});
  req.end();
});
"#;
    std::fs::write(&entry, source).unwrap();
    let output = dir.join("app");
    build(&entry, &output, &[], &[], &[], &dir.join("registry"), &[]).unwrap();
    let result = Command::new(&output).output().unwrap();
    assert!(result.status.success(), "{}", String::from_utf8_lossy(&result.stderr));
    // Expected output produced by Node 22 running the same program.
    assert_eq!(String::from_utf8_lossy(&result.stdout), "status 200 boolean\n");
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn closure_assigns_a_later_uninitialized_let() {
    let dir = std::env::temp_dir().join(format!("thaw-cli-closure_assigns_later_let-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let entry = dir.join("main.js");
    let source = r#"function run(register) {
  register(function() { flowing = false; });
  let flowing;
  flowing = true;
  console.log(flowing);
  return () => flowing;
}
let saved;
const get = run((f) => { saved = f; });
saved();
console.log(get());
"#;
    std::fs::write(&entry, source).unwrap();
    let output = dir.join("app");
    build(&entry, &output, &[], &[], &[], &dir.join("registry"), &[]).unwrap();
    let result = Command::new(&output).output().unwrap();
    assert!(result.status.success(), "{}", String::from_utf8_lossy(&result.stderr));
    // Expected output produced by Node 22 running the same program.
    assert_eq!(String::from_utf8_lossy(&result.stdout), "true\nfalse\n");
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn closure_calls_a_later_function_that_reads_literal_lets() {
    let dir = std::env::temp_dir().join(format!("thaw-cli-closure_calls_later_function-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let entry = dir.join("main.js");
    let source = r#"function run(register) {
  register(function() { flow(); });
  let chunks = 3;
  function flow() {
    while (chunks-- > 0) console.log("chunk", chunks);
  }
}
let saved;
run((f) => { saved = f; });
saved();
"#;
    std::fs::write(&entry, source).unwrap();
    let output = dir.join("app");
    build(&entry, &output, &[], &[], &[], &dir.join("registry"), &[]).unwrap();
    let result = Command::new(&output).output().unwrap();
    assert!(result.status.success(), "{}", String::from_utf8_lossy(&result.stderr));
    // Expected output produced by Node 22 running the same program.
    assert_eq!(String::from_utf8_lossy(&result.stdout), "chunk 2\nchunk 1\nchunk 0\n");
    let _ = std::fs::remove_dir_all(dir);
}
