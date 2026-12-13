#[test]
fn deflate_params_changes_the_level_mid_stream_like_node() {
    let dir = std::env::temp_dir().join(format!("thaw-cli-deflate_params-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let entry = dir.join("main.ts");
    let source = r#"import * as zlib from 'node:zlib';

const data = Buffer.alloc(30000);
let seed = 12345;
for (let i = 0; i < data.length; i++) {
  seed = (seed * 1103515245 + 12345) % 2147483648;
  data[i] = (seed >> 16) & 255;
}
const chunk1 = data.subarray(0, 12288);
const chunk2 = data.subarray(12288);
const deflater = zlib.createDeflate({ level: 9, strategy: zlib.constants.Z_DEFAULT_STRATEGY });
const bufs: any[] = [];
const read = (): void => {
  let buf: any;
  while ((buf = deflater.read()) !== null) bufs.push(buf);
};
deflater.write(chunk1, () => {
  deflater.params(0, zlib.constants.Z_DEFAULT_STRATEGY, () => {
    while (deflater.read());
    deflater.on('readable', read);
    deflater.end(chunk2);
  });
  while (deflater.read());
});
process.once('exit', () => {
  const actual = Buffer.concat(bufs);
  console.log(actual.subarray(0, 5).toString('hex'), actual.length, actual.subarray(actual.length - 9).toString('hex'));
  console.log(Buffer.compare(actual.subarray(5, 5 + chunk2.length), chunk2));
});
"#;
    std::fs::write(&entry, source).unwrap();
    let output = dir.join("app");
    build(&entry, &output, &[], &[], &[], &dir.join("registry"), &[]).unwrap();
    let result = Command::new(&output).output().unwrap();
    assert!(result.status.success(), "{}", String::from_utf8_lossy(&result.stderr));
    // Expected output produced by Node 22 running the same program.
    let expected = r#"
013045cfba 17721 9bf161117970bf1b5e
0
"#;
    assert_eq!(String::from_utf8_lossy(&result.stdout), expected.trim_start_matches('\n'));
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn zstd_rejects_duplicate_parameter_keys_like_node() {
    let dir = std::env::temp_dir().join(format!("thaw-cli-zstd_dup_keys-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let entry = dir.join("main.ts");
    let source = r#"import * as zlib from 'node:zlib';

const attempt = (label: string, f: () => any): void => {
  try {
    f();
    console.log(label, 'ok');
  } catch (e: any) {
    console.log(label, e.name, e.code, e.message);
  }
};
attempt('dup compress', () => zlib.createZstdCompress({ params: { '0': 0, '00': 0 } }));
attempt('dup decompress', () => zlib.createZstdDecompress({ params: { '0': 0, '00': 0 } }));
attempt('distinct', () => zlib.createZstdCompress({ params: { '0': 0, '1': 1 } }));
attempt('range', () => zlib.createZstdCompress({ params: { 10000: 0 } }));
"#;
    std::fs::write(&entry, source).unwrap();
    let output = dir.join("app");
    build(&entry, &output, &[], &[], &[], &dir.join("registry"), &[]).unwrap();
    let result = Command::new(&output).output().unwrap();
    assert!(result.status.success(), "{}", String::from_utf8_lossy(&result.stderr));
    // Expected output produced by Node 22 running the same program.
    let expected = r#"
dup compress RangeError ERR_ZSTD_INVALID_PARAM 00 is not a valid zstd parameter
dup decompress RangeError ERR_ZSTD_INVALID_PARAM 00 is not a valid zstd parameter
distinct Error ERR_ZLIB_INITIALIZATION_FAILED Setting parameter failed
range RangeError ERR_ZSTD_INVALID_PARAM 10000 is not a valid zstd parameter
"#;
    assert_eq!(String::from_utf8_lossy(&result.stdout), expected.trim_start_matches('\n'));
    let _ = std::fs::remove_dir_all(dir);
}
