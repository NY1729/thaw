/// node:util `deprecate` argument checks, `toUSVString`, `aborted` / `transferableAbortController` /
/// `transferableAbortSignal` / `getCallSites` validation, `styleText` format list and Node's `parseArgs`
/// (messages, short groups, negation, tokens). Runtime-created util errors print `Name [CODE]: message`.
/// The expected text is Node 22 running tests/util_surface/main.ts.
#[test]
fn util_surface_matches_node() {
    let dir = std::env::temp_dir().join(format!("thaw-cli-util_surface-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let entry = dir.join("main.ts");
    std::fs::write(&entry, include_str!("util_surface/main.ts")).unwrap();
    let output = dir.join("app");
    build(&entry, &output, &[], &[], &[], &dir.join("registry"), &[]).unwrap();
    let result = run_app(Command::new(&output).current_dir(&dir));
    assert!(result.status.success(), "{}", String::from_utf8_lossy(&result.stderr));
    assert_eq!(String::from_utf8_lossy(&result.stdout), include_str!("util_surface/expected.txt"));
    let _ = std::fs::remove_dir_all(dir);
}
