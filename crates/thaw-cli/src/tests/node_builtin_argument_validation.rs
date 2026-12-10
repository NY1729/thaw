#[test]
fn node_builtin_called_without_arguments_throws_at_run_time() {
    let dir = std::env::temp_dir().join(format!("thaw-cli-builtin_missing_args-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let entry = dir.join("main.js");
    let source = r#"import fs from "fs";
try { fs.readdir(); } catch (e) { console.log(e.name, e.code); }
fs.stat(".", {}, (err, stats) => console.log("stat", err === null, stats.isDirectory()));
"#;
    std::fs::write(&entry, source).unwrap();
    let output = dir.join("app");
    build(&entry, &output, &[], &[], &[], &dir.join("registry"), &[]).unwrap();
    let result = Command::new(&output).output().unwrap();
    assert!(result.status.success(), "{}", String::from_utf8_lossy(&result.stderr));
    // Expected output produced by Node 22 running the same program.
    assert_eq!(String::from_utf8_lossy(&result.stdout), "TypeError ERR_INVALID_ARG_TYPE\nstat true true\n");
    let _ = std::fs::remove_dir_all(dir);
}
