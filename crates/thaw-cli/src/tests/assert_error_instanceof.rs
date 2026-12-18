/// An `AssertionError` thrown by node:assert and caught as `any` is an instance of `assert.AssertionError`
/// (answered by the engine's own prototype chain), and its stack header carries the error code like Node's.
#[test]
fn caught_assertion_error_is_instance_of_assertion_error() {
    let dir = std::env::temp_dir().join(format!("thaw-cli-assert-instanceof-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let entry = dir.join("main.ts");
    std::fs::write(
        &entry,
        r#"import assert from 'node:assert';
function a(f: () => void): void {
  try {
    f();
    console.log("no throw");
  } catch (e: any) {
    console.log(e.name, e instanceof assert.AssertionError, e instanceof Error);
    console.log(String(e.stack).split("\n")[0]);
  }
}
a(() => assert.strictEqual(1, 2));
a(() => assert.ok(true));
"#,
    )
    .unwrap();
    let output = dir.join("app");
    build(&entry, &output, &[], &[], &[], &dir.join("registry"), &[]).unwrap();
    let result = Command::new(&output).output().unwrap();
    assert!(result.status.success(), "{}", String::from_utf8_lossy(&result.stderr));
    assert_eq!(
        String::from_utf8_lossy(&result.stdout),
        "AssertionError true true\nAssertionError [ERR_ASSERTION]: Expected values to be strictly equal:\nno throw\n"
    );
    let _ = std::fs::remove_dir_all(dir);
}
