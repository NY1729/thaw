/// An entry that calls its own `main()` at top level (the `if (entry guard) await main()` idiom) runs it once:
/// the program-level `main` auto-invoke applies only when the entry does not call it itself.
#[test]
fn entry_calling_main_itself_runs_it_once() {
    let dir = std::env::temp_dir().join(format!("thaw-cli-entry-guard-main-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let entry = dir.join("main.ts");
    std::fs::write(
        &entry,
        r#"async function main(): Promise<void> {
  console.log("ran");
}
if (process.argv.length > 0) {
  await main();
}
"#,
    )
    .unwrap();
    let output = dir.join("app");
    build(&entry, &output, &[], &[], &[], &dir.join("registry"), &[]).unwrap();
    let result = Command::new(&output).output().unwrap();
    assert!(result.status.success(), "{}", String::from_utf8_lossy(&result.stderr));
    assert_eq!(String::from_utf8_lossy(&result.stdout), "ran\n");
    let _ = std::fs::remove_dir_all(dir);
}
