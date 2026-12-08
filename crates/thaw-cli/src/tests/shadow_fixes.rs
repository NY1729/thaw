#[test]
fn function_body_declarations_shadow_module_level_names_like_node() {
    let dir = std::env::temp_dir().join(format!("thaw-cli-function_body_declarations_shadow_module_level_names_like_node-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let entry = dir.join("main.ts");
    let source = r#"const num = 10;
function f(): number { const num = 20; return num; }
const g = (): number => { const num = 30; return num; };
console.log(f(), g(), num);
"#;
    std::fs::write(&entry, source).unwrap();
    let output = dir.join("app");
    build(&entry, &output, &[], &[], &[], &dir.join("registry"), &[]).unwrap();
    let result = Command::new(&output).output().unwrap();
    assert!(result.status.success(), "{}", String::from_utf8_lossy(&result.stderr));
    // Expected output produced by Node 22 running the same program.
    assert_eq!(String::from_utf8_lossy(&result.stdout), "20 30 10\n");
    let _ = std::fs::remove_dir_all(dir);
}
