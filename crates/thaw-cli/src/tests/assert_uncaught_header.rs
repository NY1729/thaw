/// An uncaught node:assert failure prints Node's header `AssertionError [ERR_ASSERTION]: ...` and own keys in Node's
/// order (`generatedMessage`, `code`, `actual`, `expected`, `operator`, `diff`; no `name`).
#[test]
fn uncaught_assertion_error_prints_the_code_in_its_header() {
    let dir = std::env::temp_dir().join(format!("thaw-cli-assert-uncaught-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let entry = dir.join("main.ts");
    std::fs::write(&entry, "import assert from 'node:assert';\nassert.strictEqual(1, 2);\n").unwrap();
    let output = dir.join("app");
    build(&entry, &output, &[], &[], &[], &dir.join("registry"), &[]).unwrap();
    let result = Command::new(&output).output().unwrap();
    assert!(!result.status.success());
    let stderr = String::from_utf8_lossy(&result.stderr);
    assert!(stderr.starts_with("AssertionError [ERR_ASSERTION]: Expected values to be strictly equal:\n\n1 !== 2\n"), "{stderr}");
    assert!(stderr.contains("generatedMessage: true,\n  code: 'ERR_ASSERTION',\n  actual: 1,\n  expected: 2,\n  operator: 'strictEqual',\n  diff: 'simple'\n}"), "{stderr}");
    assert!(!stderr.contains("name:"), "{stderr}");
    let _ = std::fs::remove_dir_all(dir);
}
