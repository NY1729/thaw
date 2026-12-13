#[test]
fn brotli_decompress_bounds_output_by_backpressure_like_node() {
    let dir = std::env::temp_dir().join(format!("thaw-cli-brotli_bounded_output-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let entry = dir.join("main.ts");
    let source = r#"import zlib from 'zlib';
const bomb = zlib.brotliCompressSync(Buffer.alloc(64 * 1024 * 1024));
const d: any = zlib.createBrotliDecompress();
d.end(bomb);
setTimeout(() => {
  console.log(d._readableState.buffer.length, d.readableLength, d.readableLength <= d.readableHighWaterMark + 16384);
  let total = 0;
  d.on('data', (c: Buffer) => { total += c.length; });
  d.on('end', () => console.log('total', total));
}, 500);
"#;
    std::fs::write(&entry, source).unwrap();
    let output = dir.join("app");
    build(&entry, &output, &[], &[], &[], &dir.join("registry"), &[]).unwrap();
    let result = Command::new(&output).output().unwrap();
    assert!(result.status.success(), "{}", String::from_utf8_lossy(&result.stderr));
    // Expected output produced by Node 22 running the same program.
    assert_eq!(String::from_utf8_lossy(&result.stdout), "4 65536 true\ntotal 67108864\n");
    let _ = std::fs::remove_dir_all(dir);
}
