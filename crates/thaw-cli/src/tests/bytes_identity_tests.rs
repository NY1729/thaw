#[test]
fn native_byte_views_keep_their_identity_across_thaw_js_like_node() {
    let dir = std::env::temp_dir().join(format!("thaw-cli-bytes_identity-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let entry = dir.join("main.ts");
    // `assert.strictEqual` is thaw-js: the same native view must arrive as the same object, a transferred (detached) one must not.
    let source = r#"import assert from "assert";
function main(): void {
  const ab = new ArrayBuffer(8);
  const buf = Buffer.from(ab);
  assert.strictEqual(buf.buffer, ab);
  assert.strictEqual(buf.buffer, buf.buffer);
  const u = new Uint8Array(ab);
  assert.strictEqual(u.buffer, buf.buffer);
  assert.notStrictEqual(buf, u);
  console.log("before", ab.byteLength, ab.detached);
  const moved = ab.transfer();
  assert.strictEqual(moved, moved);
  assert.notStrictEqual(moved, ab);
  assert.strictEqual(ab, ab);
  console.log("after", ab.byteLength, moved.byteLength, ab.detached, moved.detached);
  const grown = new ArrayBuffer(4, { maxByteLength: 16 });
  assert.strictEqual(grown, grown);
  grown.resize(8);
  assert.strictEqual(grown, grown);
  console.log("resized", grown.byteLength);
}
"#;
    std::fs::write(&entry, source).unwrap();
    let output = dir.join("app");
    build(&entry, &output, &[], &[], &[], &dir.join("registry"), &[]).unwrap();
    let result = Command::new(&output).output().unwrap();
    assert!(result.status.success(), "{}{}", String::from_utf8_lossy(&result.stdout), String::from_utf8_lossy(&result.stderr));
    // Expected output produced by Node 22 running the same program.
    assert_eq!(String::from_utf8_lossy(&result.stdout), "before 8 false\nafter 0 8 true false\nresized 8\n");
    let _ = std::fs::remove_dir_all(dir);
}
