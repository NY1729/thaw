#[test]
fn buffer_offset_checks_apply_to_callback_parameters() {
    let dir = std::env::temp_dir().join(format!("thaw-cli-buffer_offset_checks_apply_to_callback_parameters-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let entry = dir.join("main.ts");
    let source = r#"const b = Buffer.alloc(4);
['', '0', null, true].forEach((off: any) => {
  try { b.writeInt8(1, off); console.log('no throw'); } catch (e: any) { console.log(e.code); }
  try { b.readInt8(off); console.log('no throw'); } catch (e: any) { console.log(e.code); }
});
"#;
    std::fs::write(&entry, source).unwrap();
    let output = dir.join("app");
    build(&entry, &output, &[], &[], &[], &dir.join("registry"), &[]).unwrap();
    let result = Command::new(&output).output().unwrap();
    assert!(result.status.success(), "{}", String::from_utf8_lossy(&result.stderr));
    // Expected output produced by Node 22 running the same program.
    assert_eq!(String::from_utf8_lossy(&result.stdout), "ERR_INVALID_ARG_TYPE\nERR_INVALID_ARG_TYPE\nERR_INVALID_ARG_TYPE\nERR_INVALID_ARG_TYPE\nERR_INVALID_ARG_TYPE\nERR_INVALID_ARG_TYPE\nERR_INVALID_ARG_TYPE\nERR_INVALID_ARG_TYPE\n");
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn buffer_write_evaluates_value_before_offset_like_node() {
    let dir = std::env::temp_dir().join(format!("thaw-cli-buffer_write_argument_order-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let entry = dir.join("main.ts");
    let source = r#"const buf = Buffer.alloc(4);
const log = (name: string, value: number): number => { console.log(name); return value; };
const boom = (): number => { console.log("value throws"); throw new Error("boom"); };
buf.writeUInt8(log("v", 1), log("o", 2));
try { buf.writeUInt8(boom(), log("o2", 1)); } catch (e: any) { console.log(e.message); }
["x", 3].forEach((off: any) => {
  try { buf.writeUInt8(log("v3", 9), off); } catch (e: any) { console.log(e.code); }
});
console.log(buf[2], buf[1], buf[3]);
"#;
    std::fs::write(&entry, source).unwrap();
    let output = dir.join("app");
    build(&entry, &output, &[], &[], &[], &dir.join("registry"), &[]).unwrap();
    let result = Command::new(&output).output().unwrap();
    assert!(result.status.success(), "{}", String::from_utf8_lossy(&result.stderr));
    // Expected output produced by Node 22 running the same program.
    assert_eq!(String::from_utf8_lossy(&result.stdout), "v\no\nvalue throws\nboom\nv3\nERR_INVALID_ARG_TYPE\nv3\n1 0 9\n");
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn buffer_to_string_clamps_negative_range_like_node() {
    let dir = std::env::temp_dir().join(format!("thaw-cli-buffer_to_string_clamps_negative_range-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let entry = dir.join("main.ts");
    let source = r#"const b = Buffer.from('abc');
console.log('[' + b.toString('ascii', -1, 3) + '][' + b.toString('ascii', 1, -1.2) + '][' + b.toString('ascii', 0, -1) + '][' + b.toString('ascii', -Infinity, 3) + ']');
"#;
    std::fs::write(&entry, source).unwrap();
    let output = dir.join("app");
    build(&entry, &output, &[], &[], &[], &dir.join("registry"), &[]).unwrap();
    let result = Command::new(&output).output().unwrap();
    assert!(result.status.success(), "{}", String::from_utf8_lossy(&result.stderr));
    // Expected output produced by Node 22 running the same program.
    assert_eq!(String::from_utf8_lossy(&result.stdout), "[abc][][][abc]\n");
    let _ = std::fs::remove_dir_all(dir);
}
