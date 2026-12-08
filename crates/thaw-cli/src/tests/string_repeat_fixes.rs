#[test]
fn string_repeat_past_the_max_string_length_throws_like_node() {
    let dir = std::env::temp_dir().join(format!("thaw-cli-string_repeat_past_the_max_string_length_throws_like_node-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let entry = dir.join("main.ts");
    let source = r#"function t(f: () => void): string { try { f(); return "ok"; } catch (e: any) { return e.name + ":" + e.message; } }
const n = 536870888;
console.log(t(() => " ".repeat(n + 1)));
console.log(t(() => "ab".repeat(n / 2 + 1)));
console.log(t(() => "".repeat(2 ** 31)));
console.log(t(() => "x".repeat(-1)));
console.log(t(() => "ab".repeat(3)));
"#;
    std::fs::write(&entry, source).unwrap();
    let output = dir.join("app");
    build(&entry, &output, &[], &[], &[], &dir.join("registry"), &[]).unwrap();
    let result = Command::new(&output).output().unwrap();
    assert!(result.status.success(), "{}", String::from_utf8_lossy(&result.stderr));
    // Expected output produced by Node 22 running the same program.
    assert_eq!(String::from_utf8_lossy(&result.stdout), "RangeError:Invalid string length\nRangeError:Invalid string length\nok\nRangeError:Invalid count value: -1\nok\n");
    let _ = std::fs::remove_dir_all(dir);
}
