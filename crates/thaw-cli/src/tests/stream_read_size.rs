#[test]
fn readable_read_parses_size_and_enforces_the_one_gib_limit() {
    let dir = std::env::temp_dir().join(format!("thaw-cli-stream_read_size-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let entry = dir.join("main.ts");
    let source = r#"import * as stream from 'node:stream';
for (const size of ['1', '1.0', 1] as any[]) {
  const r = new stream.Readable({ read() {}, highWaterMark: 0 });
  r.read(size);
  console.log((r as any)._readableState.highWaterMark);
}
const r2 = new stream.Readable({ read() {} });
try { r2.read(0x40000000 + 1); } catch (e: any) { console.log(e.name, e.code, e.message); }
const r3 = new stream.Readable({ read() {}, highWaterMark: 0 });
r3.read(100);
console.log((r3 as any)._readableState.highWaterMark);
"#;
    std::fs::write(&entry, source).unwrap();
    let output = dir.join("app");
    build(&entry, &output, &[], &[], &[], &dir.join("registry"), &[]).unwrap();
    let result = Command::new(&output).output().unwrap();
    assert!(result.status.success(), "{}", String::from_utf8_lossy(&result.stderr));
    // Expected output produced by Node 22 running the same program.
    assert_eq!(
        String::from_utf8_lossy(&result.stdout),
        "1\n1\n1\nRangeError ERR_OUT_OF_RANGE The value of \"size\" is out of range. It must be <= 1GiB. Received 1073741825\n128\n"
    );
    let _ = std::fs::remove_dir_all(dir);
}
