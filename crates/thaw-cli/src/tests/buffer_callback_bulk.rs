#[test]
fn buffer_callback_argument_decodes_in_bulk() {
    let dir = std::env::temp_dir().join(format!("thaw-cli-buffer_callback_bulk-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let entry = dir.join("main.ts");
    let source = r#"import * as zlib from 'node:zlib';
function main(): void {
  const src = Buffer.alloc(300);
  for (let i = 0; i < 300; i++) src[i] = (i * 7 + 3) & 255;
  const back = zlib.gunzipSync(zlib.gzipSync(src));
  let sum = 0;
  for (let i = 0; i < back.length; i++) sum += back[i];
  console.log(back.length, sum, back.equals(src));
  let total = 0;
  let first = '';
  const g = zlib.createGzip({ level: 0 });
  g.on('data', (c: Buffer) => { total += c.length; if (first === '') first = c.toString('hex').slice(0, 20); });
  g.on('end', () => { console.log(total > 0, first); });
  g.write(src.subarray(10, 200));
  g.write(Buffer.from([0, 1, 255, 128]));
  g.end(Buffer.alloc(0));
  let btotal = 0;
  const h = zlib.createGunzip();
  h.on('data', (c: Uint8Array) => { btotal += c.length; });
  h.on('end', () => { console.log(btotal); });
  h.end(zlib.gzipSync(src.subarray(5, 105)));
}
"#;
    std::fs::write(&entry, source).unwrap();
    let output = dir.join("app");
    build(&entry, &output, &[], &[], &[], &dir.join("registry"), &[]).unwrap();
    let result = Command::new(&output).output().unwrap();
    assert!(result.status.success(), "{}", String::from_utf8_lossy(&result.stderr));
    // Expected output produced by Node 22 running the same program.
    let expected = r#"300 37602 true
100
true 1f8b0800000000000403
"#;
    assert_eq!(String::from_utf8_lossy(&result.stdout), expected);
    let _ = std::fs::remove_dir_all(dir);
}
