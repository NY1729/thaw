#[test]
fn non_finite_numbers_survive_a_class_called_without_new() {
    let dir = std::env::temp_dir().join(format!("thaw-cli-non_finite_class_call-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let entry = dir.join("main.ts");
    let source = r#"import * as stream from 'node:stream';
for (const v of [NaN, Infinity, -Infinity, 5]) {
  try { stream.Readable({ highWaterMark: v } as any); console.log('call ok', v); } catch (e: any) { console.log('call', e.code, e.message); }
  try { new stream.Readable({ highWaterMark: v } as any); console.log('new ok', v); } catch (e: any) { console.log('new', e.code, e.message); }
}
"#;
    std::fs::write(&entry, source).unwrap();
    let output = dir.join("app");
    build(&entry, &output, &[], &[], &[], &dir.join("registry"), &[]).unwrap();
    let result = Command::new(&output).output().unwrap();
    assert!(result.status.success(), "{}", String::from_utf8_lossy(&result.stderr));
    // Expected output produced by Node 22 running the same program.
    let invalid = |value: &str| format!("ERR_INVALID_ARG_VALUE The property 'options.highWaterMark' is invalid. Received {value}\n");
    let mut expected = String::new();
    for value in ["NaN", "Infinity", "-Infinity"] {
        expected += &format!("call {}new {}", invalid(value), invalid(value));
    }
    expected += "call ok 5\nnew ok 5\n";
    assert_eq!(String::from_utf8_lossy(&result.stdout), expected);
    let _ = std::fs::remove_dir_all(dir);
}
