#[test]
fn zlib_stream_lifecycle_matches_node() {
    let dir = std::env::temp_dir().join(format!("thaw-cli-zlib_stream_lifecycle-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let entry = dir.join("main.ts");
    let source = r#"import zlib from 'zlib';
const z: any = zlib;
const g = z.createGzip();
g.destroy();
console.log(g._handle, g._closed);
const d = z.createGunzip();
console.log(d._closed);
const df = z.createDeflate();
df.resume();
df.params(0, 0, () => {
  console.log('params', df._level, df._strategy);
  df.end();
});
"#;
    std::fs::write(&entry, source).unwrap();
    let output = dir.join("app");
    build(&entry, &output, &[], &[], &[], &dir.join("registry"), &[]).unwrap();
    let result = Command::new(&output).output().unwrap();
    assert!(result.status.success(), "{}", String::from_utf8_lossy(&result.stderr));
    // Expected output produced by Node 22 running the same program.
    assert_eq!(
        String::from_utf8_lossy(&result.stdout),
        "null true\nfalse\nparams 0 0\n"
    );
    let _ = std::fs::remove_dir_all(dir);
}
