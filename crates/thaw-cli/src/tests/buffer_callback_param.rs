#[test]
fn buffer_callback_parameter_is_a_byte_view() {
    let dir = std::env::temp_dir().join(format!("thaw-cli-buffer_callback_param-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let entry = dir.join("main.ts");
    let source = r#"import * as fs from 'node:fs';
import * as os from 'node:os';
import * as path from 'node:path';
function main(): void {
  const file = path.join(os.tmpdir(), 'thaw-bc-' + process.pid + '.bin');
  const src = Buffer.alloc(40);
  for (let i = 0; i < 40; i++) src[i] = (i * 37 + 250) & 255;
  fs.writeFileSync(file, src);
  const chunks: Buffer[] = [];
  const s = fs.createReadStream(file, { highWaterMark: 16 });
  s.on('data', (c: Buffer) => {
    chunks.push(c);
    const first = c[0];
    const last = c[c.length - 1];
    const sl = c.slice(1, 4);
    let sum = 0;
    for (const b of c) sum += b;
    const spread = [...c.subarray(0, 3)];
    console.log('chunk', first, last, c.length, sl.length, sl[0], c.readUInt8(1), sum, spread.join('-'), Buffer.concat([c, c]).length, c.toString('hex').slice(0, 8), c.indexOf(c[2]));
  });
  s.on('end', () => {
    const all = Buffer.concat(chunks);
    console.log('end', all.length, all.equals(src));
    fs.unlinkSync(file);
  });
}
"#;
    std::fs::write(&entry, source).unwrap();
    let output = dir.join("app");
    build(&entry, &output, &[], &[], &[], &dir.join("registry"), &[]).unwrap();
    let result = Command::new(&output).output().unwrap();
    assert!(result.status.success(), "{}", String::from_utf8_lossy(&result.stderr));
    // Expected output produced by Node 22 running the same program.
    let expected = r#"chunk 250 37 16 3 31 31 2040 250-31-68 32 fa1f4469 2
chunk 74 117 16 3 111 111 1784 74-111-148 32 4a6f94b9 2
chunk 154 157 8 3 191 191 988 154-191-228 16 9abfe409 2
end 40 true
"#;
    assert_eq!(String::from_utf8_lossy(&result.stdout), expected);
    let _ = std::fs::remove_dir_all(dir);
}
