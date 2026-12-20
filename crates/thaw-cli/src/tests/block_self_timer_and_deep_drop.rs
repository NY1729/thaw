// A block-local arrow naming itself as a timer callback, and releasing a 100000-deep object chain.
// Expected outputs were produced by Node 22 running the same programs.

#[test]
fn block_local_arrow_passes_itself_to_a_timer() {
    let source = r#"if (process.argv.length > 0) {
  let n = 0;
  const tick = () => { console.log("tick", n); if (++n < 3) setImmediate(tick); };
  tick();
}
"#;
    assert_eq!(build_and_run_js("block_self_timer", "main.ts", source, None), "tick 0\ntick 1\ntick 2\n");
}

#[test]
fn deep_object_chain_is_released_without_overflowing_the_stack() {
    let dir = std::env::temp_dir().join(format!("thaw-cli-deep-drop-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let entry = dir.join("main.ts");
    std::fs::write(
        &entry,
        r#"let o: any = {};
const root = o;
for (let i = 0; i < 100000; i++) { o.a = {}; o = o.a; }
try { JSON.stringify(root); console.log("ok"); } catch (e: any) { console.log(e.constructor.name); }
"#,
    )
    .unwrap();
    let output = dir.join("app");
    build(&entry, &output, &[], &[], &[], &dir.join("registry"), &[]).unwrap();
    // A small stack: the recursive drop of the chain overflowed it after the program printed.
    let result = Command::new("sh").arg("-c").arg("ulimit -s 2048; ./app").current_dir(&dir).output().unwrap();
    assert!(result.status.success(), "{:?} {}", result.status, String::from_utf8_lossy(&result.stderr));
    assert_eq!(String::from_utf8_lossy(&result.stdout), "RangeError\n");
    let _ = std::fs::remove_dir_all(dir);
}
